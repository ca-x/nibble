use std::collections::{BTreeMap, btree_map::Entry};

use axum::{
    Json,
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use chrono::{DateTime, Duration, Local, NaiveDateTime, SecondsFormat, TimeZone as _, Utc};
use serde::Deserialize;

use crate::{
    App,
    auth::User,
    db::gist,
    gists::{self, CompatPatch, Edit, Visibility},
};

use super::{
    Api, GistDetails, authenticated, base_url, check_write_scope, detail, gist_location,
    json_input, load_visible, require_unarchived, with_location, write_error,
};

#[derive(Default, Deserialize)]
pub(super) struct GistInput {
    title: Option<String>,
    description: Option<String>,
    visibility: Option<String>,
    expire: Option<String>,
    expires_at: Option<String>,
    files: Option<BTreeMap<String, Option<FileInput>>>,
}

#[derive(Deserialize)]
struct FileInput {
    content: Option<String>,
    filename: Option<String>,
}

pub(super) async fn create(
    State(app): State<App>,
    headers: HeaderMap,
    request: Request,
) -> Result<Response, Api> {
    let user = authenticated(&app, &headers).await?;
    check_write_scope(&user)?;
    let input: GistInput = json_input(&app, request).await?;
    let edit = new_gist(input)?;
    let _guard = app.writer.lock().await;
    let row = gists::create_compat_locked(&app, &user, edit)
        .await
        .map_err(|error| write_error(error, "failed to create gist"))?;
    let base = base_url(&app, &headers);
    let details = saved_detail(&app, &base, &user, &row).await?;
    with_location(StatusCode::CREATED, gist_location(&base, &row.id), details)
}

pub(super) async fn update(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    request: Request,
) -> Result<Json<GistDetails>, Api> {
    let user = authenticated(&app, &headers).await?;
    check_write_scope(&user)?;
    let input = json_input::<GistInput>(&app, request).await;
    let _guard = app.writer.lock().await;
    let row = update_locked(&app, &user, &id, input).await?;
    Ok(Json(
        saved_detail(&app, &base_url(&app, &headers), &user, &row).await?,
    ))
}

/// Both HTTP edit shapes take the lock after reading the body. Visibility and
/// ownership errors still take precedence over body validation.
pub(super) async fn update_locked(
    app: &App,
    user: &User,
    id: &str,
    input: Result<GistInput, Api>,
) -> Result<gist::Model, Api> {
    let mut row = writable_gist(app, user, id).await?;
    require_unarchived(&row)?;
    let GistInput {
        title,
        description,
        visibility,
        files,
        ..
    } = input?;
    let files = files.filter(|files| !files.is_empty());
    if title.is_none() && description.is_none() && visibility.is_none() && files.is_none() {
        return Err(Api::validation(
            "at least one of description, title, visibility, or files must be set",
        ));
    }
    if row.pending.is_some() {
        row = gists::refresh_locked(app, row)
            .await
            .map_err(|error| write_error(error, "failed to update gist"))?;
        require_unarchived(&row)?;
    }
    let files = if let Some(files) = files {
        validate_metadata(
            title.as_deref().unwrap_or(&row.title),
            description.as_deref().unwrap_or(&row.description),
        )?;
        let snapshot = gists::snapshot(app, &row).await.map_err(|error| {
            if error.is_client_error() {
                Api::new(
                    StatusCode::CONFLICT,
                    "This gist contains binary files. Use Git to edit it.",
                )
            } else {
                Api::validation("failed to read current files")
            }
        })?;
        Some(merge_files(snapshot, files)?)
    } else {
        None
    };
    let patch = CompatPatch {
        title,
        description,
        visibility: visibility.as_deref().map(parse_visibility),
        files,
    };
    gists::edit_compat_locked(app, user, row, patch)
        .await
        .map_err(|error| write_error(error, "failed to update gist"))
}

pub(super) async fn delete(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, Api> {
    let user = authenticated(&app, &headers).await?;
    check_write_scope(&user)?;
    let _guard = app.writer.lock().await;
    let row = writable_gist(&app, &user, &id).await?;
    gists::delete_locked(&app, row)
        .await
        .map_err(|error| write_error(error, "failed to delete gist"))?;
    Ok(StatusCode::NO_CONTENT)
}

async fn saved_detail(
    app: &App,
    base: &str,
    user: &User,
    row: &gist::Model,
) -> Result<GistDetails, Api> {
    let revision = row.revision.as_deref().ok_or_else(Api::internal)?;
    detail(app, base, Some(user), row, revision).await
}

async fn writable_gist(app: &App, user: &User, id: &str) -> Result<gist::Model, Api> {
    let row = load_visible(app, Some(user), id).await?;
    gists::can_write(user, &row)
        .map_err(|_| Api::forbidden("You are not the owner of this gist"))?;
    Ok(row)
}

fn new_gist(input: GistInput) -> Result<Edit, Api> {
    let mut files = BTreeMap::new();
    let mut first_filename = None;
    for (name, entry) in input.files.unwrap_or_default() {
        let Some(content) = entry
            .and_then(|file| file.content)
            .filter(|body| !body.is_empty())
        else {
            continue;
        };
        let mut name = clean_name(&name);
        if name.is_empty() {
            name = format!("gistfile{}.txt", files.len() + 1);
        }
        let name = name.trim().to_owned();
        if first_filename.is_none() {
            first_filename = Some(name.clone());
        }
        insert_file(&mut files, name, content)?;
    }
    let title = input.title.unwrap_or_default();
    let description = input.description.unwrap_or_default();
    validate_metadata(&title, &description)?;
    validate_files(&files)?;
    let title = if title.is_empty() {
        first_filename.ok_or_else(|| Api::validation("Files: not enough"))?
    } else {
        title
    };
    Ok(Edit {
        title,
        description,
        visibility: parse_visibility(input.visibility.as_deref().unwrap_or_default()),
        topics: Vec::new(),
        files,
        message: String::new(),
        archived: None,
        revision: None,
        version: None,
        expires_at: parse_expiry(input.expire.as_deref(), input.expires_at.as_deref())?,
    })
}

fn parse_visibility(value: &str) -> Visibility {
    match value {
        "1" | "unlisted" => Visibility::Unlisted,
        "2" | "private" => Visibility::Private,
        _ => Visibility::Public,
    }
}

fn parse_expiry(preset: Option<&str>, date: Option<&str>) -> Result<Option<String>, Api> {
    let invalid = || Api::validation("Invalid expiration date");
    let now = Utc::now();
    let expiry = if let Some(date) = date {
        let date = date.trim();
        DateTime::parse_from_rfc3339(date)
            .ok()
            .map(|time| time.with_timezone(&Utc))
            .or_else(|| {
                ["%Y-%m-%dT%H:%M", "%Y-%m-%dT%H:%M:%S"]
                    .iter()
                    .find_map(|format| NaiveDateTime::parse_from_str(date, format).ok())
                    .and_then(|local| Local.from_local_datetime(&local).single())
                    .map(|time| time.with_timezone(&Utc))
            })
            .filter(|time| *time > now)
            .ok_or_else(invalid)?
    } else {
        let duration = match preset.unwrap_or_default() {
            "" | "never" => return Ok(None),
            "1hour" => Duration::hours(1),
            "12hours" => Duration::hours(12),
            "1day" => Duration::days(1),
            "7days" => Duration::days(7),
            "15days" => Duration::days(15),
            _ => return Err(invalid()),
        };
        now + duration
    };
    let seconds = DateTime::from_timestamp(expiry.timestamp(), 0).ok_or_else(invalid)?;
    Ok(Some(seconds.to_rfc3339_opts(SecondsFormat::Millis, true)))
}

fn clean_name(name: &str) -> String {
    let base = name
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    match base {
        "." | ".." => String::new(),
        _ => base.replace('\\', ""),
    }
}

fn validate_metadata(title: &str, description: &str) -> Result<(), Api> {
    if title.chars().count() > 250 {
        return Err(Api::validation("Title is too long"));
    }
    if description.chars().count() > 1000 {
        return Err(Api::validation("Description is too long"));
    }
    Ok(())
}

fn validate_files(files: &BTreeMap<String, String>) -> Result<(), Api> {
    if files.is_empty() {
        return Err(Api::validation("Files: not enough"));
    }
    if files.len() > 100
        || files.values().any(|content| content.contains('\0'))
        || files.values().map(String::len).sum::<usize>() > gists::MAX_TEXT_BYTES
    {
        return Err(Api::validation(
            "Use 1–100 text files with a total size under 2 MiB",
        ));
    }
    for name in files.keys() {
        if name.split('/').any(|part| {
            part.len() > 255
                || matches!(part, "" | "." | "..")
                || part.eq_ignore_ascii_case(".git")
                || part.contains(['\\', '\0'])
        }) {
            return Err(Api::validation("Use valid paths for file names"));
        }
        if name
            .match_indices('/')
            .any(|(index, _)| files.contains_key(&name[..index]))
        {
            return Err(Api::validation(format!(
                "files: file and directory names collide: {name}"
            )));
        }
    }
    Ok(())
}

fn merge_files(
    current: BTreeMap<String, String>,
    mut patch: BTreeMap<String, Option<FileInput>>,
) -> Result<BTreeMap<String, String>, Api> {
    let mut merged = BTreeMap::new();
    for (name, body) in current {
        let Some(entry) = patch.remove(&name) else {
            insert_file(&mut merged, name, body)?;
            continue;
        };
        if let Some(entry) = entry.filter(|file| file.filename.is_some() || file.content.is_some())
        {
            let name = rename_file(name, entry.filename);
            insert_file(&mut merged, name, entry.content.unwrap_or(body))?;
        }
    }
    for (name, entry) in patch {
        if let Some(FileInput {
            content: Some(content),
            filename,
        }) = entry
        {
            let name = clean_name(filename.as_deref().unwrap_or(&name))
                .trim()
                .to_owned();
            insert_file(&mut merged, name, content)?;
        }
    }
    validate_files(&merged)?;
    Ok(merged)
}

fn rename_file(name: String, new_name: Option<String>) -> String {
    match new_name {
        Some(new_name) if new_name != name => clean_name(&new_name).trim().to_owned(),
        _ => name,
    }
}

fn insert_file(
    files: &mut BTreeMap<String, String>,
    name: String,
    content: String,
) -> Result<(), Api> {
    if name.is_empty() {
        return Err(Api::validation("files: filename cannot be empty"));
    }
    match files.entry(name) {
        Entry::Vacant(entry) => {
            entry.insert(content);
            Ok(())
        }
        Entry::Occupied(entry) => Err(Api::validation(format!(
            "files: duplicate filename after merge: {}",
            entry.key()
        ))),
    }
}
