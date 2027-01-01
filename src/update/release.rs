//! Read only public release metadata. The download URLs are constructed from
//! a validated version and a fixed platform name, never from user input.
use std::{io::Read, time::Duration};

use anyhow::{Context, Result, bail, ensure};
use reqwest::Client;
use semver::Version;
use serde::Deserialize;

use super::{MAX_BINARY, checksum};

const LATEST: &str = "https://api.github.com/repos/ANSHSINGH050404/catcode/releases/latest";
const DOWNLOAD: &str = "https://github.com/ANSHSINGH050404/catcode/releases/download";
const MAX_ARCHIVE: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
pub(super) struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    digest: Option<String>,
}

pub(super) fn client() -> Result<Client> {
    Ok(Client::builder()
        .user_agent(concat!("catcode/", env!("CARGO_PKG_VERSION")))
        .https_only(true)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(120))
        .build()?)
}

async fn download(request: reqwest::RequestBuilder, limit: usize) -> Result<Vec<u8>> {
    let mut response = request.send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= limit - bytes.len(),
            "Release download exceeds size limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub(super) async fn latest(client: &Client) -> Result<(Version, Release)> {
    let request = client.get(LATEST).timeout(Duration::from_secs(10));
    let info: Release = serde_json::from_slice(&download(request, 1024 * 1024).await?)?;
    Ok((info.version()?, info))
}

fn platform() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Ok("cat-windows-x86_64.zip"),
        ("linux", "x86_64") => Ok("cat-linux-x86_64.tar.gz"),
        ("macos", "aarch64") => Ok("cat-macos-arm64.tar.gz"),
        (os, arch) => bail!("No cat release for {os} on {arch}"),
    }
}

impl Release {
    fn version(&self) -> Result<Version> {
        let v = Version::parse(
            self.tag_name
                .strip_prefix('v')
                .context("Invalid release tag")?,
        )?;
        ensure!(
            !self.draft && !self.prerelease && v.pre.is_empty() && v.build.is_empty(),
            "Expected a stable cat release"
        );
        Ok(v)
    }

    async fn asset(&self, client: &Client, name: &str, limit: usize) -> Result<Vec<u8>> {
        let asset = self
            .assets
            .iter()
            .find(|a| a.name == name)
            .with_context(|| format!("Release is missing {name}"))?;
        let url = format!("{DOWNLOAD}/{}/{name}", self.tag_name);
        let bytes = download(client.get(url), limit).await?;
        let expected = format!("sha256:{}", checksum(&bytes));
        ensure!(
            asset.digest.as_deref() == Some(&expected),
            "GitHub digest mismatch for {name}"
        );
        Ok(bytes)
    }

    pub(super) async fn binary(&self, client: &Client) -> Result<Vec<u8>> {
        let name = platform()?;
        let sums = self.asset(client, "SHA256SUMS", 16384).await?;
        let archive = self.asset(client, name, MAX_ARCHIVE).await?;
        verify(&archive, std::str::from_utf8(&sums)?, name)?;
        unpack(&archive)
    }
}

fn verify(archive: &[u8], sums: &str, name: &str) -> Result<()> {
    let mut matches = sums
        .lines()
        .filter_map(|line| line.split_once("  "))
        .filter(|(_, file)| *file == name);
    let (digest, _) = matches.next().context("Missing release checksum")?;
    ensure!(
        matches.next().is_none() && digest == checksum(archive),
        "SHA256SUMS verification failed for {name}"
    );
    Ok(())
}

// Stream just the expected regular file into memory. No archive path is
// ever used as a destination, even if an archive contains additional files.
fn read_binary(reader: impl Read) -> Result<Vec<u8>> {
    let mut binary = Vec::new();
    reader.take(MAX_BINARY + 1).read_to_end(&mut binary)?;
    ensure!(
        !binary.is_empty() && binary.len() as u64 <= MAX_BINARY,
        "Invalid executable size"
    );
    Ok(binary)
}

#[cfg(windows)]
fn unpack(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    let file = archive.by_name("cat.exe")?;
    ensure!(
        file.is_file() && !file.is_symlink(),
        "Expected a regular cat.exe"
    );
    read_binary(file)
}

#[cfg(unix)]
fn unpack(bytes: &[u8]) -> Result<Vec<u8>> {
    let reader = flate2::read::GzDecoder::new(bytes).take(MAX_BINARY + 8 * 1024 * 1024);
    let mut archive = tar::Archive::new(reader);
    for entry in archive.entries()? {
        let file = entry?;
        if file.path_bytes().as_ref() == b"cat" {
            ensure!(
                file.header().entry_type().is_file(),
                "Expected a regular cat executable"
            );
            return read_binary(file);
        }
    }
    bail!("Missing cat executable in release archive")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_accepts_stable_version_tags() -> Result<()> {
        let mut release = Release {
            tag_name: "v0.10.0".into(),
            draft: false,
            prerelease: false,
            assets: vec![],
        };
        assert!(release.version()? > Version::parse("0.9.9")?);
        release.draft = true;
        assert!(release.version().is_err());
        release.draft = false;
        release.prerelease = true;
        assert!(release.version().is_err());
        release.prerelease = false;
        for invalid in ["latest", "v1", "v0.2.0-beta", "v1.2.3+meta", "v1.2.3/other"] {
            release.tag_name = invalid.into();
            assert!(release.version().is_err());
        }
        Ok(())
    }

    #[test]
    fn matching_filename_and_unique_checksum_are_required() -> Result<()> {
        let bytes = b"cat archive";
        let sums = format!("{}  cat.zip\n", checksum(bytes));
        verify(bytes, &sums, "cat.zip")?;
        assert!(verify(b"broken", &sums, "cat.zip").is_err());
        assert!(verify(bytes, &sums, "other.zip").is_err());
        assert!(verify(bytes, &sums.repeat(2), "cat.zip").is_err());
        Ok(())
    }

    #[tokio::test]
    async fn bounded_download_rejects_error_responses_and_oversized_payloads() {
        let (server, _requests) = crate::test_server::serve(vec![
            "404 Not Found\r\nConnection: close\r\n\r\nmissing".into(),
            "200 OK\r\nConnection: close\r\n\r\nabcdef".into(),
        ]);
        let client = Client::builder().no_proxy().build().unwrap();
        assert!(download(client.get(&server), 1024).await.is_err());
        assert!(download(client.get(&server), 5).await.is_err());
    }

    #[cfg(windows)]
    fn archive(name: &str) -> Result<Vec<u8>> {
        use std::io::Write;
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        zip.write_all(b"binary")?;
        Ok(zip.finish()?.into_inner())
    }

    #[cfg(unix)]
    fn archive(name: &str) -> Result<Vec<u8>> {
        let encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        let mut tar = tar::Builder::new(encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(6);
        header.set_mode(0o755);
        tar.append_data(&mut header, name, &b"binary"[..])?;
        Ok(tar.into_inner()?.finish()?)
    }

    #[test]
    fn only_reads_the_root_executable() -> Result<()> {
        let name = if cfg!(windows) { "cat.exe" } else { "cat" };
        assert_eq!(unpack(&archive(name)?)?, b"binary");
        assert!(unpack(&archive(&format!("extra/{name}"))?).is_err());
        assert!(unpack(b"broken").is_err());
        assert!(read_binary(&b""[..]).is_err());
        Ok(())
    }
}
