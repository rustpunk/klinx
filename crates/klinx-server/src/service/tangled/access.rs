//! A PDS grant does not prove the knot still accepts this account. Probe the
//! same DID and RPC used for the transfer before allowing working-copy access.
use super::{
    authorization::{Credential, Operation},
    *,
};
use base64::{Engine, engine::general_purpose::STANDARD};

impl Provider {
    pub(in crate::service) fn knot(&self) -> &str {
        if fixture(&self.bobbin) {
            &self.bobbin
        } else {
            "https://knot1.tangled.sh"
        }
    }

    pub(in crate::service) async fn git_basic(
        &self,
        key: &blake3::Hash,
        credential: &Credential,
        repo_did: &str,
        name: &str,
        operation: Operation,
    ) -> Option<(String, String)> {
        if !valid_did(repo_did) || credential.expires <= Instant::now() {
            return None;
        }
        let repo = self.repository(repo_did).await?;
        if repo["owner_did"] != credential.did || repo["name"] != name {
            return None;
        }
        let default_branch = repo["default_branch"].as_str()?.to_owned();
        let token = self
            .service_auth(key, credential, repo_did, operation)
            .await?;
        let basic = STANDARD.encode(format!("x-tangled-token:{token}"));
        if basic.len() > 8192 {
            return None;
        }
        let service = match operation {
            Operation::UploadPack => "git-upload-pack",
            Operation::ReceivePack => "git-receive-pack",
        };
        let mut auth = header::HeaderValue::from_str(&format!("Basic {basic}")).ok()?;
        auth.set_sensitive(true);
        // Use the same redirect-disabled HTTP client as provider discovery.
        // Omitting Git-Protocol requests a v0 service announcement.
        let response = self
            .client
            .get(format!("{}/{repo_did}/info/refs", self.knot()))
            .query(&[("service", service)])
            .header(header::AUTHORIZATION, auth)
            .header(header::CACHE_CONTROL, "no-cache")
            .send()
            .await
            .ok()?;
        let mut types = response.headers().get_all(header::CONTENT_TYPE).iter();
        let mime = types.next()?.to_str().ok()?;
        if types.next().is_some()
            || !mime.eq_ignore_ascii_case(&format!("application/x-{service}-advertisement"))
        {
            return None;
        }
        let bytes = oidc::read_bytes(response, 1024 * 1024).await?;
        (credential.expires > Instant::now() && advertised(&bytes, service))
            .then_some((basic, default_branch))
    }
}

// Consume complete pkt-lines so an ERR packet, a partial response or a
// preamble without a ref advertisement cannot authorize private file reads.
fn advertised(bytes: &[u8], service: &str) -> bool {
    let message = format!("# service={service}\n");
    let prefix = format!("{:04x}{message}0000", message.len() + 4);
    let Some(mut remaining) = bytes.strip_prefix(prefix.as_bytes()) else {
        return false;
    };
    let mut saw_ref = false;
    while remaining.len() >= 4 {
        let (length, _) = remaining.split_at(4);
        if length == b"0000" {
            return saw_ref && remaining.len() == 4;
        }
        if !length.iter().all(u8::is_ascii_hexdigit) {
            return false;
        }
        let Some(n) = std::str::from_utf8(length)
            .ok()
            .and_then(|s| usize::from_str_radix(s, 16).ok())
        else {
            return false;
        };
        if !(5..=65520).contains(&n) || n > remaining.len() {
            return false;
        }
        let line = &remaining[4..n];
        if line.starts_with(b"ERR ") {
            return false;
        }
        if !saw_ref {
            let Some(space) = line.iter().position(|&b| b == b' ') else {
                return false;
            };
            if !matches!(space, 40 | 64)
                || !line[..space].iter().all(u8::is_ascii_hexdigit)
                || line.len() <= space + 1
            {
                return false;
            }
            saw_ref = true;
        }
        remaining = &remaining[n..];
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_a_complete_service_specific_ref_advertisement() {
        for service in ["git-upload-pack", "git-receive-pack"] {
            let msg = format!("# service={service}\n");
            let prefix = format!("{:04x}{msg}0000", msg.len() + 4);
            for (width, algorithm) in [(40, "sha1"), (64, "sha256")] {
                let line = format!("{} HEAD\0object-format={algorithm}\n", "a".repeat(width));
                let valid = format!("{prefix}{:04x}{line}0000", line.len() + 4);
                assert!(advertised(valid.as_bytes(), service));
                assert!(!advertised(valid.as_bytes(), "other"));
                assert!(!advertised(valid.trim_end_matches('0').as_bytes(), service));
                assert!(!advertised(format!("{valid}extra").as_bytes(), service));
            }
            for suffix in [
                "",
                "0000",
                "000dERR auth\n0000",
                "ffff",
                "0030missing",
                "0004",
                "zzzz",
            ] {
                assert!(!advertised(format!("{prefix}{suffix}").as_bytes(), service));
            }
        }
    }
}
