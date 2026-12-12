//! Explicit Authentication (AuthN) and Authorization (AuthZ) layer for Oxidite.
//!
//! - **AuthN (`authenticate_bearer`)** verifies credentials (`od1.` device token, rotating user
//!   session token, or constant-time master token) and yields an immutable [`AuthPrincipal`].
//! - **AuthZ (`authorize`)** evaluates whether an [`AuthPrincipal`] is allowed to perform a
//!   specific [`Action`] on a resource, separating identity verification from access control.

use axum::http::{HeaderMap, header};
use uuid::Uuid;

use crate::AppState;
use crate::api_error::ApiError;
use crate::auth::UserRole;
use crate::security;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMethod {
    DeviceToken,
    UserSessionToken,
    MasterToken,
    ClusterToken,
    ShareToken,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthPrincipal {
    pub user_id: String,
    pub role: UserRole,
    pub method: AuthMethod,
    pub device_id: Option<Uuid>,
}

impl AuthPrincipal {
    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.role == UserRole::Admin || self.user_id == "admin"
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    ListSessions,
    ManageSession { owner_matches: bool },
    CreateShare { owner_matches: bool },
    RevokeShare { owner_matches: bool },
    ListDevices,
    IssueDeviceGrant,
    ManageDevice { owner_matches: bool },
    ViewClusterNodes,
    ViewOverview,
    AdminShutdown,
    ManageSettings,
    AccessWorkspace,
    ViewMetrics,
}

/// AuthN: Extracts and verifies an `Authorization: Bearer <token>` header into an [`AuthPrincipal`].
pub async fn authenticate_bearer(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<AuthPrincipal, ApiError> {
    let auth_header = headers
        .get(header::AUTHORIZATION)
        .and_then(|h| h.to_str().ok());
    let Some(raw_header) = auth_header else {
        return Err(ApiError::unauthorized("Missing Authorization header"));
    };
    let token = raw_header
        .strip_prefix("Bearer ")
        .unwrap_or(raw_header)
        .trim();
    if token.is_empty() {
        return Err(ApiError::unauthorized("Empty bearer token"));
    }

    if let Ok(principal) = state.devices.authenticate(token).await {
        let role = if principal.user_id == "admin" {
            UserRole::Admin
        } else {
            state.auth.role_for_user_id(&principal.user_id)
        };
        Ok(AuthPrincipal {
            user_id: principal.user_id,
            role,
            method: AuthMethod::DeviceToken,
            device_id: Some(principal.device_id),
        })
    } else if let Some(uid) = state.auth.validate_token(token) {
        let role = state.auth.role_for_user_id(&uid);
        Ok(AuthPrincipal {
            user_id: uid,
            role,
            method: AuthMethod::UserSessionToken,
            device_id: None,
        })
    } else if security::is_master_token(token, &state.token) {
        Ok(AuthPrincipal {
            user_id: "admin".to_string(),
            role: UserRole::Admin,
            method: AuthMethod::MasterToken,
            device_id: None,
        })
    } else {
        Err(ApiError::unauthorized("Invalid or expired access token"))
    }
}

/// AuthZ: Evaluates whether `principal` is authorized to perform `action`.
pub fn authorize(principal: &AuthPrincipal, action: Action) -> Result<(), ApiError> {
    // Cluster and share tokens are strictly scoped to WebSocket session attach/control.
    if matches!(
        principal.method,
        AuthMethod::ClusterToken | AuthMethod::ShareToken
    ) {
        return Err(ApiError::forbidden(
            "Scoped cluster/share credentials cannot access REST management endpoints",
        ));
    }

    match action {
        Action::AdminShutdown => {
            if principal.method == AuthMethod::MasterToken {
                Ok(())
            } else {
                Err(ApiError::forbidden(
                    "Only the local gateway master token may request daemon shutdown",
                ))
            }
        }
        Action::ManageSession { owner_matches }
        | Action::CreateShare { owner_matches }
        | Action::RevokeShare { owner_matches }
        | Action::ManageDevice { owner_matches } => {
            if principal.is_admin() || owner_matches {
                Ok(())
            } else {
                Err(ApiError::forbidden(
                    "You do not have permission to modify this resource",
                ))
            }
        }
        Action::ListSessions
        | Action::ListDevices
        | Action::IssueDeviceGrant
        | Action::ViewClusterNodes
        | Action::ViewOverview
        | Action::ManageSettings
        | Action::AccessWorkspace
        | Action::ViewMetrics => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::StatusCode;

    #[test]
    fn enforces_authn_vs_authz_boundaries() {
        let regular = AuthPrincipal {
            user_id: "u-alice".into(),
            role: UserRole::User,
            method: AuthMethod::UserSessionToken,
            device_id: None,
        };
        let device_admin = AuthPrincipal {
            user_id: "admin".into(),
            role: UserRole::Admin,
            method: AuthMethod::DeviceToken,
            device_id: Some(Uuid::new_v4()),
        };
        let master = AuthPrincipal {
            user_id: "admin".into(),
            role: UserRole::Admin,
            method: AuthMethod::MasterToken,
            device_id: None,
        };
        let share = AuthPrincipal {
            user_id: "viewer_1".into(),
            role: UserRole::User,
            method: AuthMethod::ShareToken,
            device_id: None,
        };

        // Regular user can manage own session, denied on others and AdminShutdown
        assert!(
            authorize(
                &regular,
                Action::ManageSession {
                    owner_matches: true
                }
            )
            .is_ok()
        );
        assert_eq!(
            authorize(
                &regular,
                Action::ManageSession {
                    owner_matches: false
                }
            )
            .unwrap_err()
            .status,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            authorize(&regular, Action::AdminShutdown)
                .unwrap_err()
                .status,
            StatusCode::FORBIDDEN
        );

        // Paired admin device can manage sessions, but cannot shut down daemon (master-only)
        assert!(
            authorize(
                &device_admin,
                Action::ManageSession {
                    owner_matches: false
                }
            )
            .is_ok()
        );
        assert_eq!(
            authorize(&device_admin, Action::AdminShutdown)
                .unwrap_err()
                .status,
            StatusCode::FORBIDDEN
        );

        // Master token can shut down daemon
        assert!(authorize(&master, Action::AdminShutdown).is_ok());

        // Share token is denied on all REST actions
        assert_eq!(
            authorize(&share, Action::ListSessions).unwrap_err().status,
            StatusCode::FORBIDDEN
        );
    }
}
