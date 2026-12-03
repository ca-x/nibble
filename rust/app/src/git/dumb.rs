use std::{fs, io, path::PathBuf};

use anyhow::{Context, Result};

use super::{GitStore, RepoAccess, repository_command, run_git};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Resource {
    Head,
    Refs,
    PackList,
    Object,
    Pack,
    PackIndex,
}

/// A path in the Dumb HTTP protocol, parsed before it can be used on disk.
pub(crate) struct DumbResource {
    path: String,
    kind: Resource,
}

impl DumbResource {
    pub(crate) fn parse(method: &str, path: &str, query: Option<&str>) -> Option<Self> {
        if !matches!(method, "GET" | "HEAD") || query.is_some_and(|query| !query.is_empty()) {
            return None;
        }
        let kind = match path {
            "HEAD" => Resource::Head,
            "info/refs" => Resource::Refs,
            "objects/info/packs" => Resource::PackList,
            path => parse_object(path)?,
        };
        Some(Self {
            path: path.to_owned(),
            kind,
        })
    }

    pub(crate) fn content_type(&self) -> &'static str {
        match self.kind {
            Resource::Head | Resource::Refs | Resource::PackList => "text/plain; charset=utf-8",
            Resource::Object => "application/x-git-loose-object",
            Resource::Pack => "application/x-git-packed-objects",
            Resource::PackIndex => "application/x-git-packed-objects-toc",
        }
    }
}

fn parse_object(path: &str) -> Option<Resource> {
    let (directory, name) = path.strip_prefix("objects/")?.split_once('/')?;
    if directory == "pack" {
        let (oid, suffix) = name.strip_prefix("pack-")?.split_once('.')?;
        return match (lower_hex(oid, 40), suffix) {
            (true, "pack") => Some(Resource::Pack),
            (true, "idx") => Some(Resource::PackIndex),
            _ => None,
        };
    }
    (lower_hex(directory, 2) && lower_hex(name, 38)).then_some(Resource::Object)
}

fn lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

pub(crate) enum DumbPayload {
    Text(Vec<u8>),
    File { file: fs::File, len: u64 },
}

impl GitStore {
    /// Opens an application-authorized resource by stable repository ID.
    pub(crate) fn dumb(&self, id: &str, resource: DumbResource) -> Result<Option<DumbPayload>> {
        let _lock = self.lock_repo(id, RepoAccess::Read)?;
        let repository = self.repository(id)?;
        match resource.kind {
            Resource::Refs => {
                let refs = run_git(
                    repository_command(
                        &repository,
                        &[
                            "for-each-ref",
                            "--format=%(objectname)%09%(refname)%0a%(*objectname)%09%(*refname)",
                        ],
                    ),
                    &[],
                )?;
                let mut body = Vec::new();
                for line in refs.split(|&byte| byte == b'\n') {
                    if line.get(40) == Some(&b'\t') && line.len() > 41 {
                        body.extend_from_slice(line);
                        body.push(b'\n');
                    }
                }
                return Ok(Some(DumbPayload::Text(body)));
            }
            Resource::PackList => {
                return pack_list(&repository)
                    .map(|body| Some(DumbPayload::Text(body.into_bytes())));
            }
            _ => {}
        }
        let Some(path) = contained_path(&repository, &resource.path)? else {
            return Ok(None);
        };
        if !path.symlink_metadata()?.is_file() {
            return Ok(None);
        }
        let file = fs::File::open(path).context("open Git HTTP object")?;
        let metadata = file.metadata().context("inspect Git HTTP object")?;
        Ok(metadata.is_file().then(|| DumbPayload::File {
            file,
            len: metadata.len(),
        }))
    }
}

fn pack_list(repository: &std::path::Path) -> Result<String> {
    let Some(path) = contained_path(repository, "objects/pack")? else {
        return Ok(String::new());
    };
    let mut packs = Vec::new();
    for entry in fs::read_dir(path).context("list Git packs")? {
        let entry = entry?;
        let Some(name) = entry.file_name().into_string().ok() else {
            continue;
        };
        if parse_object(&format!("objects/pack/{name}")) == Some(Resource::Pack)
            && entry.file_type()?.is_file()
        {
            packs.push(name);
        }
    }
    packs.sort_unstable();
    let mut body = String::new();
    for name in packs {
        body.push_str("P ");
        body.push_str(&name);
        body.push('\n');
    }
    body.push('\n');
    Ok(body)
}

fn contained_path(repository: &std::path::Path, suffix: &str) -> Result<Option<PathBuf>> {
    let mut path = repository.to_owned();
    for component in suffix.split('/') {
        path.push(component);
        match path.symlink_metadata() {
            Ok(metadata) if metadata.is_symlink() => return Ok(None),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("inspect Git HTTP path"),
        }
    }
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, io::Read as _};

    use super::{Context, GitStore, Result, repository_command, run_git};
    use crate::git::{DumbPayload, DumbResource};

    #[test]
    fn dumb_http_allowlists_paths_and_lists_annotated_tag_refs() -> Result<()> {
        let temporary = tempfile::tempdir()?;
        let store = GitStore::new(temporary.path().to_owned());
        store.create(
            "demo",
            &BTreeMap::from([("file".into(), "demo\n".into())]),
            "Alice",
        )?;
        let head = store.head("demo")?;
        let repository = store.repository("demo")?;
        run_git(
            repository_command(
                &repository,
                &[
                    "-c",
                    "user.name=Alice",
                    "-c",
                    "user.email=alice@example.test",
                    "tag",
                    "-am",
                    "Tag",
                    "sample",
                    &head,
                ],
            ),
            &[],
        )?;
        let refs = DumbResource::parse("GET", "info/refs", None).context("ref endpoint")?;
        assert_eq!(refs.content_type(), "text/plain; charset=utf-8");
        let Some(DumbPayload::Text(refs)) = store.dumb("demo", refs)? else {
            anyhow::bail!("expected refs")
        };
        let refs = String::from_utf8(refs)?;
        assert!(refs.contains(&format!("{head}\trefs/heads/main\n")));
        assert!(refs.contains(&format!("{head}\trefs/tags/sample^{{}}\n")));

        let suffix = format!("objects/{}/{}", &head[..2], &head[2..]);
        let object = DumbResource::parse("GET", &suffix, None).context("object endpoint")?;
        assert_eq!(object.content_type(), "application/x-git-loose-object");
        let Some(DumbPayload::File { mut file, len }) = store.dumb("demo", object)? else {
            anyhow::bail!("expected loose object")
        };
        let mut bytes = Vec::new();
        assert_eq!(file.read_to_end(&mut bytes)? as u64, len);
        assert!(!bytes.is_empty());
        assert!(DumbResource::parse("POST", "HEAD", None).is_none());
        assert!(DumbResource::parse("GET", "HEAD", Some("service=git-receive-pack")).is_none());
        for invalid in [
            "config",
            "objects/../config",
            "objects/info/alternates",
            "objects/pack/../../HEAD",
        ] {
            assert!(
                DumbResource::parse("GET", invalid, None).is_none(),
                "{invalid}"
            );
        }
        Ok(())
    }
}
