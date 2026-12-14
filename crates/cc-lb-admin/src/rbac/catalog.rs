use std::collections::BTreeSet;

use serde::Serialize;

pub const CATALOG_EPOCH: u64 = 1;
pub(crate) const ROLES_READ: &str = "admin_roles:read";
pub(crate) const ROLES_WRITE: &str = "admin_roles:write";
pub(crate) const BINDINGS_READ: &str = "admin_role_bindings:read";
pub(crate) const BINDINGS_WRITE: &str = "admin_role_bindings:write";
pub(crate) const ESCALATE: &str = "admin_roles:escalate";
pub(crate) const MANAGER: [&str; 3] = [ROLES_WRITE, BINDINGS_WRITE, ESCALATE];

#[derive(Debug, Clone, Copy, Serialize)]
pub(crate) struct Permission {
    pub name: &'static str,
    pub starred: bool,
    pub viewer: bool,
}

macro_rules! permission {
    ($name:expr) => {
        permission!($name, false, false)
    };
    ($name:expr, star) => {
        permission!($name, true, false)
    };
    ($name:expr, viewer) => {
        permission!($name, false, true)
    };
    ($name:expr, $star:expr, $viewer:expr) => {
        Permission {
            name: $name,
            starred: $star,
            viewer: $viewer,
        }
    };
}

const PERMISSIONS: [Permission; 51] = [
    permission!("usage:read", viewer),
    permission!("quotas:read", viewer),
    permission!("status:read", viewer),
    permission!("upstreams:read", viewer),
    permission!("principals:read", viewer),
    permission!("plugins:read", viewer),
    permission!("request_events:list", viewer),
    permission!("request_events:get"),
    permission!("audit_logs:read"),
    permission!("config:read"),
    permission!("config:export", star),
    permission!("config:update", star),
    permission!("resources:export"),
    permission!("upstreams:create"),
    permission!("upstreams:update"),
    permission!("upstreams:delete"),
    permission!("upstreams:read_account"),
    permission!("upstreams:probe"),
    permission!("upstreams:probe_stored"),
    permission!("upstreams:warmup"),
    permission!("upstreams:claim_limit_reset"),
    permission!("upstream_credentials:update", star),
    permission!("openai_org_credential:read"),
    permission!("openai_org_credential:update", star),
    permission!("principals:create"),
    permission!("principals:update"),
    permission!("principals:delete"),
    permission!("cache_keepalive:read"),
    permission!("cache_keepalive:update"),
    permission!("principal_keys:list"),
    permission!("principal_keys:issue", star),
    permission!("principal_keys:revoke"),
    permission!("federation_issuers:read"),
    permission!("federation_issuers:write", star),
    permission!("federation_rules:read"),
    permission!("federation_rules:write", star),
    permission!("federation_identities:read"),
    permission!("federation_identities:delete"),
    permission!("federation_signing_keys:read"),
    permission!("federation_signing_keys:rotate", star),
    permission!("federation_signing_keys:retire"),
    permission!("plugins:upload", star),
    permission!("plugins:update"),
    permission!("plugins:delete"),
    permission!("plugin_chains:read"),
    permission!("plugin_chains:update", star),
    permission!(ROLES_READ),
    permission!(ROLES_WRITE),
    permission!(BINDINGS_READ),
    permission!(BINDINGS_WRITE),
    permission!(ESCALATE, star),
];

// Keep every ancestor. Only equivalent renames belong here; a split never does.
const ALIASES: &[(&str, &str)] = &[];

pub(crate) const CATALOG: Catalog = Catalog {
    epoch: CATALOG_EPOCH,
    release: env!("CARGO_PKG_VERSION"),
    permissions: &PERMISSIONS,
    aliases: ALIASES,
};

const _: () = assert!(CATALOG.valid(), "invalid RBAC catalog or aliases");

#[derive(Clone, Copy)]
pub(crate) struct Catalog {
    pub epoch: u64,
    pub release: &'static str,
    pub permissions: &'static [Permission],
    pub aliases: &'static [(&'static str, &'static str)],
}

impl Catalog {
    pub(crate) fn grants<'a>(
        self,
        names: impl IntoIterator<Item = &'a str>,
    ) -> BTreeSet<&'static str> {
        names
            .into_iter()
            .filter_map(|name| self.resolve(name))
            .collect()
    }

    pub(crate) const fn resolve(self, mut name: &str) -> Option<&'static str> {
        let mut steps = 0;
        while steps <= self.aliases.len() {
            if let Some(permission) = self.permission(name) {
                return Some(permission.name);
            }
            match self.alias_target(name) {
                Some(target) => name = target,
                None => return None,
            }
            steps += 1;
        }
        None
    }

    pub(crate) fn includes(self, names: &[String], permission: &str) -> bool {
        names.iter().any(|name| {
            name == permission
                || (!self.aliases.is_empty() && self.resolve(name) == Some(permission))
        })
    }

    pub(crate) fn viewer_eligible(self, names: &[String]) -> bool {
        names.iter().all(|name| {
            self.resolve(name)
                .and_then(|resolved| self.permission(resolved))
                .is_some_and(|permission| {
                    permission.viewer
                        && !permission.starred
                        && !permission.name.starts_with("admin_roles:")
                        && !permission.name.starts_with("admin_role_bindings:")
                })
        })
    }

    pub(crate) fn desired(self, viewer: bool) -> BTreeSet<&'static str> {
        self.permissions
            .iter()
            .filter(|permission| !viewer || permission.viewer)
            .map(|permission| permission.name)
            .collect()
    }

    pub(crate) const fn permission(self, name: &str) -> Option<&'static Permission> {
        let mut index = 0;
        while index < self.permissions.len() {
            let permission = &self.permissions[index];
            if byte_eq(permission.name, name) {
                return Some(permission);
            }
            index += 1;
        }
        None
    }

    const fn alias_target(self, name: &str) -> Option<&'static str> {
        let mut index = 0;
        while index < self.aliases.len() {
            let (alias, target) = self.aliases[index];
            if byte_eq(alias, name) {
                return Some(target);
            }
            index += 1;
        }
        None
    }

    const fn valid(self) -> bool {
        let mut index = 0;
        while index < self.permissions.len() {
            let permission = &self.permissions[index];
            if permission.viewer && permission.starred {
                return false;
            }
            let mut next = index + 1;
            while next < self.permissions.len() {
                if byte_eq(permission.name, self.permissions[next].name) {
                    return false;
                }
                next += 1;
            }
            index += 1;
        }
        index = 0;
        while index < self.aliases.len() {
            let (alias, _) = self.aliases[index];
            if self.permission(alias).is_some() || self.resolve(alias).is_none() {
                return false;
            }
            let mut next = index + 1;
            while next < self.aliases.len() {
                if byte_eq(alias, self.aliases[next].0) {
                    return false;
                }
                next += 1;
            }
            index += 1;
        }
        true
    }
}

const fn byte_eq(left: &str, right: &str) -> bool {
    let left = left.as_bytes();
    let right = right.as_bytes();
    if left.len() != right.len() {
        return false;
    }
    let mut index = 0;
    while index < left.len() {
        if left[index] != right[index] {
            return false;
        }
        index += 1;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn m_dest_probe_does_not_expand_and_unknown_names_drop() {
        assert_eq!(
            CATALOG.grants(["upstreams:probe", "retired:permission"]),
            BTreeSet::from(["upstreams:probe"])
        );
    }

    #[test]
    fn m_spell_aliases_are_transitive_and_cycles_are_invalid() {
        let catalog = Catalog {
            aliases: &[
                ("config:old", "config:older"),
                ("config:older", "config:read"),
            ],
            ..CATALOG
        };
        assert!(catalog.valid());
        assert_eq!(catalog.resolve("config:old"), Some("config:read"));
        let missing_link = Catalog {
            aliases: &[("config:old", "config:older")],
            ..catalog
        };
        assert!(!missing_link.valid());
        assert_eq!(missing_link.resolve("config:old"), None);
        let cycle = Catalog {
            aliases: &[
                ("config:old", "config:older"),
                ("config:older", "config:old"),
            ],
            ..catalog
        };
        assert!(!cycle.valid());
        assert_eq!(cycle.resolve("config:old"), None);
    }
}
