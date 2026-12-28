//! `SheetColumnMeta.masked`: whether the viewer reads a column masked.
//!
//! The engine applies masks and does not say which columns it masked, so the
//! flag is asked of `egret_perm_compile::column_mask_answers`: the same
//! evaluation `POST /perm/explain` gives, over the artifact each engine profile
//! downloads. Metastore reads only, once per `open` / `refresh`; never per window.
//!
//! The evaluation is asked about the viewer's engine username, so a flag is
//! computed only when the engine session runs as exactly that principal: a
//! delegated connection. A non-delegated one runs as the viewer's email or a
//! service credential, and its flags are `None`.
//!
//! A dataset over a physical table resolves to that table (`source::resolve`),
//! so it gets a real flag like a table tab; a virtual (SQL) dataset does not.
//!
//! `None` is an answer: egret cannot tell honestly. It is every column's flag
//! when the source is not one physical table (SQL, virtual dataset, saved
//! query), the table names no catalog, the connection is not delegated or not
//! in the viewer's workspace, the viewer has no engine username or the catalog
//! is not registered, or the lookup fails; and a column's when the profiles'
//! answer is undecidable, missing or split (see that function's doc).

use egret_core::WorkspaceContext;
use egret_perm_compile::ColumnMask;
use uuid::Uuid;

use crate::source::ResolvedSource;

/// One flag per entry of `columns`, in order.
pub async fn flags(
    pool: &sqlx::PgPool,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
    columns: &[String],
) -> Vec<Option<bool>> {
    match lookup(pool, ctx, src, columns).await {
        Ok(Some(answers)) => answers.into_iter().map(ColumnMask::known).collect(),
        Ok(None) => vec![None; columns.len()],
        Err(e) => {
            tracing::warn!(error = %e, "sheets: column mask flags unknown");
            vec![None; columns.len()]
        }
    }
}

/// [`flags`] that tells a failed lookup, and profiles without one answer, from "cannot say"
/// (`None`), for a caller that must not take the one for the other.
pub(crate) async fn lookup(
    pool: &sqlx::PgPool,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
    columns: &[String],
) -> anyhow::Result<Option<Vec<ColumnMask>>> {
    let Some(Subject {
        username,
        catalog_id,
    }) = subject(pool, ctx, src).await?
    else {
        return Ok(None);
    };
    let Some(target) = src.pin_target() else {
        return Ok(None);
    };
    let mut conn = pool.acquire().await?;
    let flags = egret_perm_compile::column_mask_answers(
        &mut conn,
        &username,
        catalog_id,
        &target.schema,
        &target.table,
        columns,
    )
    .await
    .map_err(|e| anyhow::anyhow!("{e:?}"))?;
    Ok(Some(flags))
}

/// Whether the policies surely show the viewer every one of `columns` as stored, and every row.
/// `false` when Egret cannot tell.
pub(crate) async fn reads_everything(
    pool: &sqlx::PgPool,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
    columns: &[String],
) -> anyhow::Result<bool> {
    let (Some(who), Some(target)) = (subject(pool, ctx, src).await?, src.pin_target()) else {
        return Ok(false);
    };
    let mut conn = pool.acquire().await?;
    egret_perm_compile::reads_everything(
        &mut conn,
        &who.username,
        who.catalog_id,
        &target.schema,
        &target.table,
        columns,
    )
    .await
    .map_err(|e| anyhow::anyhow!("{e:?}"))
}

/// Whether the policies can be asked about the viewer and `src` at all.
pub(crate) async fn can_tell(
    pool: &sqlx::PgPool,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
) -> anyhow::Result<bool> {
    Ok(subject(pool, ctx, src).await?.is_some())
}

/// Whom the policies are asked about, and in which catalog.
struct Subject {
    username: String,
    catalog_id: Uuid,
}

/// `None` when Egret cannot tell which principal the engine session runs as, or the source is
/// not a table of a registered catalog.
async fn subject(
    pool: &sqlx::PgPool,
    ctx: &WorkspaceContext,
    src: &ResolvedSource,
) -> anyhow::Result<Option<Subject>> {
    let Some(catalog) = src.pin_target().and_then(|t| t.catalog.as_ref()) else {
        return Ok(None);
    };
    // The flag is about the principal the engine session runs as. Only a
    // delegated connection runs as the viewer's username (impersonation or
    // the viewer's own engine token, `egret_query::execution::delegation_for`);
    // a non-delegated one runs as the viewer's email or a service credential,
    // whose masks the evaluation below would not be asked about.
    let delegated: Option<bool> = sqlx::query_scalar(
        "SELECT delegated FROM query.databases WHERE id = $1 AND workspace_id = $2",
    )
    .bind(src.database_id)
    .bind(ctx.workspace_id.0)
    .fetch_optional(pool)
    .await?;
    if delegated != Some(true) {
        return Ok(None);
    }
    let username: Option<String> =
        sqlx::query_scalar("SELECT username::text FROM users WHERE id = $1")
            .bind(ctx.principal.user_id.0)
            .fetch_optional(pool)
            .await?
            .flatten();
    let Some(username) = username else {
        return Ok(None);
    };
    let catalog_id: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM registry.catalogs WHERE name = $1")
            .bind(catalog)
            .fetch_optional(pool)
            .await?;
    let Some(catalog_id) = catalog_id else {
        return Ok(None);
    };
    Ok(Some(Subject {
        username,
        catalog_id,
    }))
}
