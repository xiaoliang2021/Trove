use crate::package::{valid_hash, Version, MAX_ARCHIVE};
use crate::{invalid, OfficialRelease, Result};
use reqwest::blocking::Client;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{Read, Write},
    path::Path,
    time::Duration,
};

/// Trove is a fork of eaclip; updates must only ever come from Trove's own
/// releases. The upstream sources published a newer eaclip build that would
/// have replaced Trove with the original project.
const GITHUB: &str = "https://api.github.com/repos/xiaoliang2021/Trove/releases/latest";
const RELEASE_TAG: &str = "https://github.com/xiaoliang2021/Trove/releases/tag";
const RELEASE_DOWNLOAD: &str = "https://github.com/xiaoliang2021/Trove/releases/download";

fn allowed_url(value: &url::Url) -> bool {
    value.scheme() == "https"
        && value.username().is_empty()
        && value.password().is_none()
        && value.port().is_none_or(|p| p == 443)
        && matches!(
            value.host_str(),
            Some(
                "api.github.com"
                    | "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}

fn client(timeout: Duration) -> Result<Client> {
    // Same provider as ClipHost; helper executes before normal host TLS setup.
    let _ = rustls::crypto::ring::default_provider().install_default();
    Ok(Client::builder()
        .user_agent(concat!("Trove-Updater/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(12))
        .timeout(timeout)
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || !allowed_url(attempt.url()) {
                attempt.error("更新源重定向不可信")
            } else {
                attempt.follow()
            }
        }))
        .build()?)
}

fn bounded_get(client: &Client, address: &str, limit: u64) -> Result<Vec<u8>> {
    let url = url::Url::parse(address).map_err(|_| invalid("更新源地址无效"))?;
    if !allowed_url(&url) {
        return Err(invalid("更新源地址不可信"));
    }
    let response = client.get(url).send()?.error_for_status()?;
    if response
        .content_length()
        .is_some_and(|length| length > limit)
    {
        return Err(invalid("更新元数据过大"));
    }
    let mut data = Vec::new();
    response.take(limit + 1).read_to_end(&mut data)?;
    if data.len() as u64 > limit {
        return Err(invalid("更新元数据过大"));
    }
    Ok(data)
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    html_url: String,
    body: Option<String>,
    assets: Vec<GithubAsset>,
}
#[derive(Deserialize)]
struct GithubAsset {
    name: String,
    size: u64,
    state: String,
    digest: Option<String>,
    browser_download_url: String,
}

fn github_release(client: &Client) -> Result<OfficialRelease> {
    let release: GithubRelease =
        serde_json::from_slice(&bounded_get(client, GITHUB, 2 * 1024 * 1024)?)?;
    parse_github(release)
}

fn parse_github(release: GithubRelease) -> Result<OfficialRelease> {
    if release.draft || release.prerelease {
        return Err(invalid("更新源不是正式发布"));
    }
    let version = release
        .tag_name
        .strip_prefix('v')
        .ok_or_else(|| invalid("发布标签不是Trove正式版"))?;
    Version::parse_release(version)?;
    let release_url = format!("{RELEASE_TAG}/v{version}");
    if release.html_url != release_url {
        return Err(invalid("发布仓库不匹配"));
    }
    let name = format!("Trove-{version}-windows-x64.zip");
    let assets: Vec<_> = release.assets.iter().filter(|a| a.name == name).collect();
    if assets.len() != 1 {
        return Err(invalid("发布缺少唯一的x64便携包"));
    }
    let asset = assets[0];
    let hash = asset
        .digest
        .as_deref()
        .and_then(|v| v.strip_prefix("sha256:"))
        .ok_or_else(|| invalid("GitHub附件缺少可信SHA-256摘要"))?;
    let address = format!("{RELEASE_DOWNLOAD}/v{version}/{name}");
    if !valid_hash(hash)
        || asset.size == 0
        || asset.size > MAX_ARCHIVE
        || asset.state != "uploaded"
        || asset.browser_download_url != address
    {
        return Err(invalid("GitHub发布附件身份或摘要无效"));
    }
    Ok(OfficialRelease {
        version: format!("{version}.0"),
        download_urls: vec![address],
        sha256: hash.to_lowercase(),
        size: Some(asset.size),
        release_url,
        release_notes: release.body,
        source: "GitHub".into(),
    })
}

/// Fetches fixed public HTTPS metadata only. This performs no filesystem writes.
pub fn check_official_release() -> Result<OfficialRelease> {
    let client = client(Duration::from_secs(12))?;
    github_release(&client)
}

pub(crate) fn check_for_version(_current: &str) -> Result<OfficialRelease> {
    check_official_release()
}

pub(crate) fn download_archive(
    release: &OfficialRelease,
    destination: &Path,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<()> {
    let client = client(Duration::from_secs(300))?;
    download_with_fetch(release, destination, progress, |address| {
        let url = url::Url::parse(address).map_err(|_| invalid("更新包URL无效"))?;
        if !allowed_url(&url) {
            return Err(invalid("更新包URL不可信"));
        }
        Ok(client.get(url).send()?.error_for_status()?)
    })
}

// The streaming verifier is shared by production HTTPS and the explicitly
// compiled simulation transport. Production source/redirect rules stay above.
fn download_with_fetch(
    release: &OfficialRelease,
    destination: &Path,
    mut progress: impl FnMut(u64, Option<u64>),
    mut fetch: impl FnMut(&str) -> Result<reqwest::blocking::Response>,
) -> Result<()> {
    let mut errors = Vec::new();
    for address in &release.download_urls {
        let mut created = false;
        let attempt = (|| {
            let mut response = fetch(address)?;
            let length = response.content_length();
            if length.is_some_and(|v| v > MAX_ARCHIVE || release.size.is_some_and(|s| v != s)) {
                return Err(invalid("更新包大小不匹配"));
            }
            let total = release.size.or(length);
            let mut file = File::options()
                .write(true)
                .create_new(true)
                .open(destination)?;
            created = true;
            let mut sha = Sha256::new();
            let mut count = 0_u64;
            let mut buffer = [0_u8; 64 * 1024];
            loop {
                let read = response.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                count += read as u64;
                if count > MAX_ARCHIVE || total.is_some_and(|n| count > n) {
                    return Err(invalid("更新包超过预期大小"));
                }
                file.write_all(&buffer[..read])?;
                sha.update(&buffer[..read]);
                progress(count, total);
            }
            file.sync_all()?;
            if count == 0
                || total.is_some_and(|n| count != n)
                || format!("{:x}", sha.finalize()) != release.sha256
            {
                return Err(invalid("更新包SHA-256或大小校验失败"));
            }
            Ok(())
        })();
        match attempt {
            Ok(()) => return Ok(()),
            Err(error) => {
                errors.push(error.to_string());
                if created && destination.exists() {
                    fs::remove_file(destination)?;
                }
            }
        }
    }
    Err(invalid(format!(
        "所有更新下载源均失败：{}",
        errors.join("；")
    )))
}

#[cfg(feature = "test-support")]
pub(crate) fn download_loopback(
    release: &OfficialRelease,
    destination: &Path,
    progress: impl FnMut(u64, Option<u64>),
) -> Result<()> {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let client = Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    download_with_fetch(release, destination, progress, |address| {
        let url = url::Url::parse(address).map_err(|_| invalid("模拟更新URL无效"))?;
        let loopback = matches!(url.host(), Some(url::Host::Ipv4(ip)) if ip == std::net::Ipv4Addr::LOCALHOST)
            || matches!(url.host(), Some(url::Host::Ipv6(ip)) if ip == std::net::Ipv6Addr::LOCALHOST);
        if url.scheme() != "http"
            || !loopback
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid("模拟下载只允许127.0.0.1或::1的HTTP地址"));
        }
        let response = client.get(url).send()?.error_for_status()?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(invalid("模拟下载拒绝重定向及非200响应"));
        }
        Ok(response)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn trove_release_json(version: &str) -> serde_json::Value {
        serde_json::json!({
            "tag_name": format!("v{version}"),
            "draft": false,
            "prerelease": false,
            "html_url": format!("https://github.com/xiaoliang2021/Trove/releases/tag/v{version}"),
            "body": "Trove release",
            "assets": [{
                "name": format!("Trove-{version}-windows-x64.zip"),
                "size": 26_003_842,
                "state": "uploaded",
                "digest": format!("sha256:{}", "a".repeat(64)),
                "browser_download_url": format!(
                    "https://github.com/xiaoliang2021/Trove/releases/download/v{version}/Trove-{version}-windows-x64.zip"
                )
            }]
        })
    }

    fn parse(json: serde_json::Value) -> Result<OfficialRelease> {
        let release: GithubRelease = serde_json::from_value(json)?;
        parse_github(release)
    }

    #[test]
    fn trove_release_is_parsed_with_digest_and_download_url() {
        let release = parse(trove_release_json("0.32.9")).unwrap();
        assert_eq!(release.version, "0.32.9.0");
        assert_eq!(release.source, "GitHub");
        assert_eq!(release.sha256, "a".repeat(64));
        assert_eq!(
            release.release_url,
            "https://github.com/xiaoliang2021/Trove/releases/tag/v0.32.9"
        );
        assert_eq!(
            release.download_urls,
            vec!["https://github.com/xiaoliang2021/Trove/releases/download/v0.32.9/Trove-0.32.9-windows-x64.zip"]
        );
    }

    #[test]
    fn trove_release_rejects_upstream_and_malformed_releases() {
        for (field, value) in [
            ("tag_name", serde_json::json!("rust-v0.32.9")),
            ("tag_name", serde_json::json!("v0.32.9-beta")),
            (
                "html_url",
                serde_json::json!("https://github.com/ceastld/eaclip/releases/tag/v0.32.9"),
            ),
            ("prerelease", serde_json::json!(true)),
            ("draft", serde_json::json!(true)),
        ] {
            let mut json = trove_release_json("0.32.9");
            json[field] = value.clone();
            assert!(parse(json).is_err(), "{field}: {value}");
        }
        let mut wrong_asset = trove_release_json("0.32.9");
        wrong_asset["assets"][0]["name"] = "eaclip-0.32.9-windows-x64.zip".into();
        assert!(parse(wrong_asset).is_err());
        let mut no_digest = trove_release_json("0.32.9");
        no_digest["assets"][0]["digest"] = serde_json::Value::Null;
        assert!(parse(no_digest).is_err());
        let mut wrong_url = trove_release_json("0.32.9");
        wrong_url["assets"][0]["browser_download_url"] =
            "https://github.com/ceastld/eaclip/releases/download/v0.32.9/eaclip-0.32.9-windows-x64.zip"
                .into();
        assert!(parse(wrong_url).is_err());
    }

    #[test]
    fn redirects_require_trove_release_https_hosts() {
        for address in [
            "http://github.com/a",
            "https://github.com.evil.test/a",
            "https://user@github.com/a",
            "https://github.com:444/a",
            "https://update.alinko.cc/eaclip/version.json",
            "https://quicker-pkgs.s3.bitiful.net/cea.cliphost.rust/version.json",
        ] {
            assert!(!allowed_url(&url::Url::parse(address).unwrap()), "{address}");
        }
        assert!(allowed_url(
            &url::Url::parse("https://release-assets.githubusercontent.com/a").unwrap()
        ));
        assert!(allowed_url(
            &url::Url::parse("https://api.github.com/repos/xiaoliang2021/Trove/releases/latest")
                .unwrap()
        ));
        assert!(!allowed_url(
            &url::Url::parse("https://api.github.com.evil.test/repos/x").unwrap()
        ));
    }
}
