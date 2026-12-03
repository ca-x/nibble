use std::io::Cursor;

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Response},
    routing::get,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use image::{ImageFormat, ImageReader, Limits};
use sea_orm::{
    ColumnTrait, DatabaseConnection, EntityTrait, FromQueryResult, QueryFilter, QuerySelect, Set,
    entity::prelude::*,
    sea_query::{Expr, OnConflict},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    App, db,
    error::{Error, Result as AppResult},
    plugins::administrator,
};

const INSTANCE: i32 = 1;
const MAX_IMAGE_BYTES: usize = 512 * 1024;
const MAX_INPUT_EDGE: u32 = 1024;
const LOGO_EDGE: u32 = 120;
const DEFAULT_LOGO: &str = "/nibble.png";
const REVISION_INITIAL: &str = "0";

#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "site_branding")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub id: i32,
    pub name: Option<String>,
    pub revision: String,
    pub logo_digest: Option<String>,
    #[sea_orm(column_type = "Blob", nullable)]
    pub logo: Option<Vec<u8>>,
}

#[derive(Copy, Clone, Debug, EnumIter, DeriveRelation)]
pub enum Relation {}
impl ActiveModelBehavior for ActiveModel {}

pub(crate) async fn migrate(db: &DatabaseConnection) -> anyhow::Result<()> {
    db::create_table(db, Entity).await?;
    Entity::insert(ActiveModel {
        id: Set(INSTANCE),
        name: Set(None),
        revision: Set(REVISION_INITIAL.into()),
        logo_digest: Set(None),
        logo: Set(None),
    })
    .on_conflict(
        OnConflict::column(Column::Id)
            .do_nothing_on([Column::Id])
            .to_owned(),
    )
    .do_nothing()
    .exec(db)
    .await?;
    Ok(())
}

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route(
            "/api/admin/branding",
            get(settings)
                .put(update)
                .layer(DefaultBodyLimit::max(MAX_IMAGE_BYTES * 3 / 2)),
        )
        .route("/assets/site-logo/{digest}", get(logo))
}

#[derive(FromQueryResult)]
pub(crate) struct Branding {
    name: Option<String>,
    revision: String,
    logo_digest: Option<String>,
}

impl Branding {
    pub(crate) fn logo_url(&self) -> String {
        self.logo_digest.as_ref().map_or_else(
            || DEFAULT_LOGO.to_owned(),
            |digest| format!("/assets/site-logo/{digest}"),
        )
    }

    pub(crate) fn name<'a>(&'a self, app: &'a App) -> &'a str {
        self.name.as_deref().unwrap_or(&app.config.instance_name)
    }
}

pub(crate) async fn current(app: &App) -> AppResult<Branding> {
    Entity::find_by_id(INSTANCE)
        .select_only()
        .columns([Column::Name, Column::Revision, Column::LogoDigest])
        .into_model::<Branding>()
        .one(&app.db)
        .await?
        .ok_or_else(|| anyhow::anyhow!("site branding row is missing").into())
}

#[derive(Serialize)]
struct Settings {
    name: Option<String>,
    default_name: String,
    logo_url: String,
    revision: String,
}

impl Settings {
    fn new(app: &App, branding: Branding) -> Self {
        let logo_url = branding.logo_url();
        Self {
            name: branding.name,
            default_name: app.config.instance_name.clone(),
            logo_url,
            revision: branding.revision,
        }
    }
}

async fn settings(State(app): State<App>, headers: HeaderMap) -> AppResult<Json<Settings>> {
    administrator(&app, &headers).await?;
    Ok(Json(Settings::new(&app, current(&app).await?)))
}

#[derive(Deserialize)]
struct Changes {
    name: Option<String>,
    revision: String,
    logo: LogoEdit,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
enum LogoEdit {
    Keep,
    Reset,
    Replace { data: String },
}

fn normalize_name(name: Option<String>) -> AppResult<Option<String>> {
    let name = name
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty());
    if name
        .as_ref()
        .is_some_and(|name| name.chars().count() > 60 || name.chars().any(char::is_control))
    {
        return Err(Error::bad("Use up to 60 characters for the site name"));
    }
    Ok(name)
}

fn decode_logo(data: &str) -> AppResult<Vec<u8>> {
    if data.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 {
        return Err(Error::bad("The logo must be at most 512 KiB"));
    }
    let invalid =
        || Error::bad("Upload a PNG, JPEG, or WebP logo no larger than 1024 × 1024 pixels");
    let bytes = STANDARD.decode(data).map_err(|_| invalid())?;
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(Error::bad("The logo must be at most 512 KiB"));
    }
    let format = image::guess_format(&bytes).map_err(|_| invalid())?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return Err(invalid());
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_INPUT_EDGE);
    limits.max_image_height = Some(MAX_INPUT_EDGE);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| invalid())?;
    let mut png = Cursor::new(Vec::new());
    let pixels = image.thumbnail(LOGO_EDGE, LOGO_EDGE).into_rgba8();
    pixels.write_to(&mut png, ImageFormat::Png)?;
    // A 120px RGBA image fits in a regular MariaDB BLOB even with incompressible pixels.
    if png.get_ref().len() > usize::from(u16::MAX) {
        return Err(invalid());
    }
    Ok(png.into_inner())
}

async fn update(
    State(app): State<App>,
    headers: HeaderMap,
    Json(changes): Json<Changes>,
) -> AppResult<Json<Settings>> {
    administrator(&app, &headers).await?;
    let previous = current(&app).await?;
    let conflict = || Error::conflict("The site branding changed. Reload it before saving.");
    if previous.revision != changes.revision {
        return Err(conflict());
    }
    let name = normalize_name(changes.name)?;
    let logo = match changes.logo {
        LogoEdit::Keep => None,
        LogoEdit::Reset => Some(None),
        LogoEdit::Replace { data } => Some(Some(
            tokio::task::spawn_blocking(move || decode_logo(&data)).await??,
        )),
    };
    let logo_digest = match &logo {
        Some(logo) => logo
            .as_ref()
            .map(|bytes| format!("{:x}", Sha256::digest(bytes))),
        None => previous.logo_digest,
    };
    let revision = Uuid::new_v4().to_string();
    let mut update = Entity::update_many()
        .col_expr(Column::Name, Expr::value(name.clone()))
        .col_expr(Column::Revision, Expr::value(revision.clone()))
        .filter(Column::Id.eq(INSTANCE))
        .filter(Column::Revision.eq(changes.revision));
    if let Some(logo) = logo {
        update = update
            .col_expr(Column::Logo, Expr::value(logo))
            .col_expr(Column::LogoDigest, Expr::value(logo_digest.clone()));
    }
    if update.exec(&app.db).await?.rows_affected != 1 {
        return Err(conflict());
    }
    Ok(Json(Settings::new(
        &app,
        Branding {
            name,
            revision,
            logo_digest,
        },
    )))
}

async fn logo(State(app): State<App>, Path(digest): Path<String>) -> AppResult<Response> {
    if digest.len() != 64 || !digest.bytes().all(|ch| ch.is_ascii_hexdigit()) {
        return Err(Error::missing());
    }
    let bytes = Entity::find_by_id(INSTANCE)
        .filter(Column::LogoDigest.eq(digest))
        .select_only()
        .column(Column::Logo)
        .into_tuple::<Option<Vec<u8>>>()
        .one(&app.db)
        .await?
        .flatten()
        .ok_or_else(Error::missing)?;
    Ok((
        [
            (header::CONTENT_TYPE, HeaderValue::from_static("image/png")),
            (
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=86400, immutable"),
            ),
        ],
        bytes,
    )
        .into_response())
}
