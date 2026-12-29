//! Engine-agnostic authorization primitives. The decision engine (Cedar) lives
//! in `egret-auth`; nothing here depends on it.

use crate::ids::{UserId, WorkspaceId};

/// The authenticated caller, as seen by the PDP.
#[derive(Debug, Clone)]
pub struct Subject {
    pub user_id: UserId,
    /// Group ids the user belongs to (direct memberships).
    pub group_ids: Vec<crate::ids::GroupId>,
    /// The real admin when this subject is being impersonated. Audit-only:
    /// authorization decisions never read it (KI-205).
    pub impersonator: Option<UserId>,
}

/// A specific BI content object being acted on, plus the ancestry (folder →
/// workspace) needed to resolve folder- and workspace-scoped grants.
#[derive(Debug, Clone)]
pub struct ObjectRef {
    pub kind: String, // "dashboard" | "chart" | "dataset" | "folder"
    pub id: uuid::Uuid,
    pub folder_id: Option<uuid::Uuid>, // None = Uncategorized
    pub workspace_id: WorkspaceId,
}

/// What the action is being taken on.
#[derive(Debug, Clone)]
pub enum Resource {
    Platform,
    Workspace(WorkspaceId),
    Object(ObjectRef),
}

/// The outcome of an authorization check.
#[derive(Debug, Clone)]
pub struct Decision {
    pub allow: bool,
    /// Ids of the policies that produced the decision (audit reason, B4).
    pub reasons: Vec<String>,
}

impl Resource {
    /// Audit resource-type discriminant.
    pub fn type_str(&self) -> &'static str {
        match self {
            Resource::Platform => "platform",
            Resource::Workspace(_) => "workspace",
            Resource::Object(_) => "object",
        }
    }
    /// The workspace this resource lives in, if any (Platform → None).
    pub fn workspace_id(&self) -> Option<crate::ids::WorkspaceId> {
        match self {
            Resource::Platform => None,
            Resource::Workspace(w) => Some(*w),
            Resource::Object(o) => Some(o.workspace_id),
        }
    }
    /// A stable string id for audit (ws uuid / "kind:uuid" / None for platform).
    pub fn id_str(&self) -> Option<String> {
        match self {
            Resource::Platform => None,
            Resource::Workspace(w) => Some(w.0.to_string()),
            Resource::Object(o) => Some(format!("{}:{}", o.kind, o.id)),
        }
    }
}

/// The single decision point. One implementation (Cedar) lives in `egret-auth`.
#[async_trait::async_trait]
pub trait Pdp: Send + Sync {
    async fn authorize(
        &self,
        subject: &Subject,
        action: &str,
        resource: &Resource,
    ) -> crate::Result<Decision>;

    /// The same decision as [`Pdp::authorize`], for a question the caller asks only to choose
    /// between answers it may give (an "is this reader an admin?" probe on a read the reader may
    /// make anyway). A decorator that audits every `authorize` does not audit this: a routine
    /// read would otherwise write a denied decision for a question the reader never asked. The
    /// caller still enforces whatever it learns; never use it as the gate of an action.
    async fn probe(
        &self,
        subject: &Subject,
        action: &str,
        resource: &Resource,
    ) -> crate::Result<Decision> {
        self.authorize(subject, action, resource).await
    }

    /// [`Pdp::probe`] for many subjects on one action and resource, answers in the order of
    /// `subjects`. An implementation may load what the decisions share once; the default asks
    /// one by one. Any error fails the whole call: the caller treats a failed probe as a refusal.
    async fn probe_many(
        &self,
        subjects: &[Subject],
        action: &str,
        resource: &Resource,
    ) -> crate::Result<Vec<Decision>> {
        let mut out = Vec::with_capacity(subjects.len());
        for subject in subjects {
            out.push(self.probe(subject, action, resource).await?);
        }
        Ok(out)
    }
}

/// A request context that resolves to a PDP subject + the resource scope of the
/// action. Implemented by the request-context shapes so `require` accepts either.
pub trait AuthTarget {
    fn subject(&self) -> Subject;
    fn resource(&self) -> Resource;
}

impl AuthTarget for crate::Principal {
    fn subject(&self) -> Subject {
        Subject {
            user_id: self.user_id,
            group_ids: self.group_ids.clone(),
            impersonator: self.impersonator.as_ref().map(|i| i.user_id),
        }
    }
    fn resource(&self) -> Resource {
        Resource::Platform
    }
}

impl AuthTarget for crate::WorkspaceContext {
    fn subject(&self) -> Subject {
        self.principal.subject()
    }
    fn resource(&self) -> Resource {
        Resource::Workspace(self.workspace_id)
    }
}

/// Enforce `action` on a specific object. Subject from `ctx`; resource is the
/// object + its ancestry (folder → workspace → platform).
pub async fn require_object(
    pdp: &dyn Pdp,
    ctx: &crate::WorkspaceContext,
    action: &str,
    object: ObjectRef,
) -> crate::Result<()> {
    debug_assert_eq!(object.workspace_id, ctx.workspace_id);
    if pdp
        .authorize(&ctx.principal.subject(), action, &Resource::Object(object))
        .await?
        .allow
    {
        Ok(())
    } else {
        Err(crate::Error::Forbidden)
    }
}

/// Enforce the write `action` of a folder's kind on the folder itself, so a folder
/// share or Block applies as it does to an object. A refusal is
/// [`crate::Error::FolderWriteRequired`].
pub async fn require_folder_write(
    pdp: &dyn Pdp,
    ctx: &crate::WorkspaceContext,
    action: &str,
    folder_id: uuid::Uuid,
) -> crate::Result<()> {
    let folder = ObjectRef {
        kind: "folder".into(),
        id: folder_id,
        folder_id: None,
        workspace_id: ctx.workspace_id,
    };
    match require_object(pdp, ctx, action, folder).await {
        Err(crate::Error::Forbidden) => Err(crate::Error::FolderWriteRequired),
        other => other,
    }
}

/// Enforce `action` for `target`: `Ok(())` if the PDP allows, `Error::Forbidden` otherwise.
pub async fn require(pdp: &dyn Pdp, target: &impl AuthTarget, action: &str) -> crate::Result<()> {
    if pdp
        .authorize(&target.subject(), action, &target.resource())
        .await?
        .allow
    {
        Ok(())
    } else {
        Err(crate::Error::Forbidden)
    }
}

#[cfg(test)]
mod audit_helpers_tests {
    use super::*;
    use crate::ids::WorkspaceId;
    #[test]
    fn resource_helpers() {
        let ws = WorkspaceId::new();
        assert_eq!(Resource::Platform.type_str(), "platform");
        assert_eq!(Resource::Platform.workspace_id(), None);
        assert_eq!(Resource::Platform.id_str(), None);
        assert_eq!(Resource::Workspace(ws).type_str(), "workspace");
        assert_eq!(Resource::Workspace(ws).workspace_id(), Some(ws));
        assert_eq!(Resource::Workspace(ws).id_str(), Some(ws.0.to_string()));
        let o = ObjectRef {
            kind: "dashboard".into(),
            id: uuid::Uuid::nil(),
            folder_id: None,
            workspace_id: ws,
        };
        let r = Resource::Object(o);
        assert_eq!(r.type_str(), "object");
        assert_eq!(r.workspace_id(), Some(ws));
        assert_eq!(r.id_str(), Some(format!("dashboard:{}", uuid::Uuid::nil())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resource_is_constructible() {
        let _ = Resource::Platform;
        let _ = Resource::Workspace(WorkspaceId::new());
    }
}

#[cfg(test)]
mod require_tests {
    use super::*;
    use crate::ids::{UserId, WorkspaceId};

    struct StubPdp {
        allow: bool,
    }
    #[async_trait::async_trait]
    impl Pdp for StubPdp {
        async fn authorize(
            &self,
            _s: &Subject,
            _a: &str,
            _r: &Resource,
        ) -> crate::Result<Decision> {
            Ok(Decision {
                allow: self.allow,
                reasons: vec![],
            })
        }
    }

    fn principal() -> crate::Principal {
        crate::Principal {
            user_id: UserId::new(),
            email: "a@b.c".into(),
            platform_roles: vec![],
            permissions: vec![],
            group_ids: vec![crate::ids::GroupId::new()],
            impersonator: None,
        }
    }

    #[test]
    fn principal_targets_platform_and_carries_groups() {
        let p = principal();
        assert!(matches!(p.resource(), Resource::Platform));
        assert_eq!(p.subject().group_ids.len(), 1);
    }

    #[test]
    fn workspace_context_targets_its_workspace() {
        let ws = WorkspaceId::new();
        let ctx = crate::WorkspaceContext {
            workspace_id: ws,
            principal: principal(),
            workspace_role: "ws_viewer".into(),
        };
        match ctx.resource() {
            Resource::Workspace(w) => assert_eq!(w, ws),
            _ => panic!("expected workspace resource"),
        }
        assert_eq!(ctx.subject().group_ids.len(), 1);
    }

    #[tokio::test]
    async fn require_allows_and_forbids() {
        let p = principal();
        assert!(require(&StubPdp { allow: true }, &p, "x:y").await.is_ok());
        assert!(matches!(
            require(&StubPdp { allow: false }, &p, "x:y").await,
            Err(crate::Error::Forbidden)
        ));
    }

    fn object_for(ws: WorkspaceId) -> ObjectRef {
        ObjectRef {
            kind: "dashboard".into(),
            id: uuid::Uuid::new_v4(),
            folder_id: None,
            workspace_id: ws,
        }
    }

    #[tokio::test]
    async fn require_object_allows_and_forbids() {
        let ws = WorkspaceId::new();
        let ctx = crate::WorkspaceContext {
            workspace_id: ws,
            principal: principal(),
            workspace_role: "ws_viewer".into(),
        };
        assert!(require_object(
            &StubPdp { allow: true },
            &ctx,
            "dashboard:read",
            object_for(ws),
        )
        .await
        .is_ok());
        assert!(matches!(
            require_object(
                &StubPdp { allow: false },
                &ctx,
                "dashboard:read",
                object_for(ws),
            )
            .await,
            Err(crate::Error::Forbidden)
        ));
    }
}
