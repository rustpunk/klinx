//! A group can narrow access to a provisioned checkout. It never assigns one.
use serde::{Deserialize, Deserializer, Serialize, de};
use std::{collections::HashMap, fmt};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Role {
    Viewer,
    Editor,
}

#[derive(Default)]
pub(super) enum GroupRoles {
    #[default]
    Assigned,
    Mapped(HashMap<String, Role>),
}

fn valid_group(group: &str) -> bool {
    !group.is_empty()
        && group.len() <= 512
        && group.trim() == group
        && !group.chars().any(char::is_control)
}

// Omission preserves existing subject grants. Null, empty and duplicate
// mappings must never quietly turn a restrictive policy into editor access.
impl<'de> Deserialize<'de> for GroupRoles {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Groups;
        impl<'de> de::Visitor<'de> for Groups {
            type Value = GroupRoles;
            fn expecting(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
                out.write_str("a non-empty map of distinct group names to workspace roles")
            }
            fn visit_map<A: de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut roles = HashMap::new();
                while let Some((name, role)) = map.next_entry::<String, Role>()? {
                    if !valid_group(&name) || roles.insert(name, role).is_some() {
                        return Err(de::Error::custom("invalid or duplicate workspace group"));
                    }
                }
                if roles.is_empty() {
                    return Err(de::Error::custom("empty workspace group map"));
                }
                Ok(GroupRoles::Mapped(roles))
            }
        }
        deserializer.deserialize_map(Groups)
    }
}

impl GroupRoles {
    pub(super) fn resolve(&self, claim: &serde_json::Value) -> Option<Role> {
        let Self::Mapped(roles) = self else {
            return Some(Role::Editor);
        };
        let mut grant = None;
        for item in claim.as_array()? {
            let group = item.as_str().filter(|name| valid_group(name))?;
            if let Some(&role) = roles.get(group)
                && grant != Some(Role::Editor)
            {
                grant = Some(role);
            }
        }
        grant
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn omission_is_the_only_legacy_default() {
        assert_eq!(
            GroupRoles::default().resolve(&json!(null)),
            Some(Role::Editor)
        );
        for input in [
            "null",
            "{}",
            "[]",
            r#"{"":"editor"}"#,
            r#"{" ops":"viewer"}"#,
            r#"{"ops":"admin"}"#,
            r#"{"ops":"editor","ops":"viewer"}"#,
        ] {
            assert!(
                serde_json::from_str::<GroupRoles>(input).is_err(),
                "{input}"
            );
        }
    }

    #[test]
    fn exact_membership_required_and_all_entries_checked() {
        let policy: GroupRoles =
            serde_json::from_value(json!({"/read": "viewer", "write":"editor"})).unwrap();
        for missing in [
            json!(null),
            json!("write"),
            json!([]),
            json!(["read"]),
            json!(["Write"]),
            json!(["write", 1]),
            json!(["write", " "]),
        ] {
            assert_eq!(policy.resolve(&missing), None);
        }
        assert_eq!(
            policy.resolve(&json!(["other", "/read"])),
            Some(Role::Viewer)
        );
        for groups in [json!(["write", "/read"]), json!(["/read", "write"])] {
            assert_eq!(policy.resolve(&groups), Some(Role::Editor));
        }
    }
}
