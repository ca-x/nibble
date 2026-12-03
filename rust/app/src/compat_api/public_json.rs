use std::fmt::Write as _;

use axum::{
    Json,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use serde::Serialize;

use crate::{App, gists, transport};

use super::{
    Api, GistFile, TRUNCATE_LIMIT, base_url, char_boundary, current, files_at, internal, load_user,
    load_visible, query_value,
};

#[derive(Serialize)]
struct PublicGist {
    owner: String,
    id: String,
    uuid: String,
    title: String,
    description: String,
    created_at: String,
    visibility: String,
    files: Vec<PublicFile>,
    topics: Vec<String>,
    embed: Embed,
}

#[derive(Serialize)]
struct PublicFile {
    filename: String,
    size: u64,
    human_size: String,
    content: String,
    truncated: bool,
    #[serde(rename = "type")]
    kind: &'static str,
}

#[derive(Serialize)]
struct Embed {
    html: String,
    css: String,
    js: String,
    js_dark: String,
    js_light: String,
    js_auto: String,
}

/// Handles the `.json` format of the existing owner and repository Web alias.
pub(crate) async fn gist_json(
    State(app): State<App>,
    Path((owner, repo)): Path<(String, String)>,
    request: Request,
) -> Response {
    let (parts, _) = request.into_parts();
    let mut response = render(&app, &owner, &repo, &parts.headers, &parts.uri)
        .await
        .unwrap_or_else(IntoResponse::into_response);
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response
}

async fn render(
    app: &App,
    owner: &str,
    repo: &str,
    headers: &HeaderMap,
    uri: &Uri,
) -> Result<Response, Api> {
    let missing = || Api::new(StatusCode::NOT_FOUND, "Gist not found");
    let user = match current(app, headers).await {
        Ok(user) => user,
        Err(Api(StatusCode::UNAUTHORIZED, _)) => None,
        Err(error) => return Err(error),
    };
    let owner = load_user(app, owner).await.map_err(|error| match error {
        Api(StatusCode::NOT_FOUND, _) => missing(),
        _ => error,
    })?;
    let found = transport::resolve_repository(app, &owner.id, repo)
        .await
        .map_err(internal)?
        .ok_or_else(missing)?;
    let row = load_visible(app, user.as_ref(), &found.id).await?;
    let private = row.visibility == "private";
    if private
        && user
            .as_ref()
            .is_some_and(|user| user.session_only().is_ok())
        && headers
            .get("sec-fetch-site")
            .is_some_and(|site| !site.is_empty() && site != "same-origin" && site != "none")
        && headers
            .get("sec-fetch-dest")
            .is_none_or(|value| value != "document")
    {
        return Err(missing());
    }
    let revision = row.revision.as_deref().ok_or_else(missing)?;
    let selected = query_value(uri, "file").filter(|value| !value.is_empty());
    let files: Vec<_> = if let Some(filename) = selected.as_ref() {
        vec![selected_file(app, &row.id, revision, filename).await?]
    } else {
        files_at(app, &row.id, revision)
            .await?
            .0
            .into_values()
            .map(PublicFile::from)
            .collect()
    };
    let base = base_url(app, headers);
    let id = transport::canonical_name(app, &owner.id, &row.id)
        .await
        .map_err(internal)?
        .unwrap_or_else(|| row.id.clone());
    let embed = embed(&base, &owner.username, &id, selected.as_deref(), &files);
    let mut response = Json(PublicGist {
        owner: owner.username,
        id,
        uuid: row.id,
        title: row.title,
        description: row.description,
        created_at: row.created_at,
        visibility: row.visibility,
        files,
        topics: serde_json::from_value(row.topics).map_err(internal)?,
        embed,
    })
    .into_response();
    if private {
        response.headers_mut().insert(
            "cross-origin-resource-policy",
            HeaderValue::from_static("same-origin"),
        );
    }
    Ok(response)
}

async fn selected_file(app: &App, id: &str, sha: &str, filename: &str) -> Result<PublicFile, Api> {
    let (id, sha, name) = (id.to_owned(), sha.to_owned(), filename.to_owned());
    let bytes = gists::git_call(app, move |git| git.read(&id, Some(&sha), &name))
        .await
        .map_err(|_| Api::new(StatusCode::NOT_FOUND, "File not found"))?;
    let size = bytes.len() as u64;
    let text = std::str::from_utf8(&bytes)
        .ok()
        .filter(|text| !text.contains('\0'));
    let content = text.map_or("", |text| &text[..char_boundary(text, TRUNCATE_LIMIT)]);
    Ok(PublicFile {
        filename: filename.to_owned(),
        size,
        human_size: human_size(size),
        content: content.to_owned(),
        truncated: bytes.len() > TRUNCATE_LIMIT,
        kind: file_kind(filename, text.is_some()),
    })
}

impl From<GistFile> for PublicFile {
    fn from(file: GistFile) -> Self {
        let text = file.encoding != "base64";
        let kind = file_kind(&file.filename, text);
        Self {
            filename: file.filename,
            size: file.size,
            human_size: human_size(file.size),
            content: if text { file.content } else { String::new() },
            truncated: file.truncated || (!text && file.size > TRUNCATE_LIMIT as u64),
            kind,
        }
    }
}

fn file_kind(filename: &str, is_text: bool) -> &'static str {
    let mime = mime_guess::from_path(filename).first_or_octet_stream();
    match mime.essence_str() {
        "image/svg+xml" => "SVG",
        "application/pdf" => "PDF",
        value if value.starts_with("image/") => "Image",
        value if value.starts_with("audio/") => "Audio",
        value if value.starts_with("video/") => "Video",
        _ if !is_text => "Binary",
        "text/csv" => "CSV",
        _ if filename.ends_with(".md") => "Markdown",
        _ if filename.ends_with(".mmd") => "Mermaid",
        _ => "Text",
    }
}

fn human_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64 / 1024.0;
    let mut unit = "KiB";
    for next in ["MiB", "GiB", "TiB", "PiB", "EiB"] {
        if size < 1024.0 {
            break;
        }
        size /= 1024.0;
        unit = next;
    }
    let factor = if size < 10.0 { 10.0 } else { 1.0 };
    let rounded = (size * factor).round() / factor;
    if rounded < 10.0 {
        format!("{rounded:.1} {unit}")
    } else {
        format!("{rounded:.0} {unit}")
    }
}

fn embed(base: &str, owner: &str, id: &str, filename: Option<&str>, files: &[PublicFile]) -> Embed {
    let mut js = format!("{base}/{owner}/{id}.js");
    let separator = if let Some(filename) = filename {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("file", filename)
            .finish();
        js.push('?');
        js.push_str(&query);
        '&'
    } else {
        '?'
    };
    let mut html = String::from("<div class=\"nibble-json-embed\">");
    for file in files {
        let _ = write!(
            html,
            "<section><header>{} · {}</header><pre>{}</pre></section>",
            escape_html(&file.filename),
            file.human_size,
            escape_html(&file.content)
        );
    }
    html.push_str("</div>");
    Embed {
        html,
        css: format!("{base}/api/v1/embed.css"),
        js_dark: format!("{js}{separator}dark"),
        js_light: format!("{js}{separator}light"),
        js_auto: format!("{js}{separator}auto"),
        js,
    }
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(super) async fn stylesheet() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        ".nibble-json-embed{color-scheme:light dark;color:CanvasText;background:Canvas}\n\
         .nibble-json-embed section{border:1px solid GrayText;border-radius:.5rem;margin-block:.5rem;overflow:hidden}\n\
         .nibble-json-embed header{background:ButtonFace;padding:.5rem .75rem;overflow-wrap:anywhere}\n\
         .nibble-json-embed pre{margin:0;padding:.75rem;overflow:auto}\n",
    )
}
