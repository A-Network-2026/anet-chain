//! First sync from the public chain archive: the `chain-archive` release of
//! A-Network-2026 on GitHub, refreshed daily by `scripts/chain-archive.mjs`
//! there. The archive is only a transport. The follower checks its SHA-256
//! against the release's `SHA256SUMS`, unpacks it to a directory on disk and
//! then verifies and appends its pages one at a time through the same path as
//! pages fetched from peers (`follower::append_page`).

use std::{
    fs::File,
    io::{self, BufReader, BufWriter, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{anyhow, bail, Context, Result};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

use crate::state::SyncHead;

pub const MAINNET_ARCHIVE_URL: &str = "https://github.com/A-Network-2026/A-Network-2026/releases/download/chain-archive/anet-mainnet-history.tar.gz";
/// About 40 times the archive of December 2026 (12 MB).
const MAX_DOWNLOAD_BYTES: u64 = 512 << 20;
/// The pages unpack to about 9 times the download.
const MAX_UNPACKED_BYTES: u64 = 16 * MAX_DOWNLOAD_BYTES;

/// `ANET_FOLLOWER_ARCHIVE_URL` replaces the mainnet archive; empty disables it.
pub fn url_from_env() -> Option<String> {
    match std::env::var("ANET_FOLLOWER_ARCHIVE_URL") {
        Ok(url) => Some(url.trim().to_owned()).filter(|url| !url.is_empty()),
        Err(_) => Some(MAINNET_ARCHIVE_URL.to_owned()),
    }
}

/// Download the archive at `url` into `dir` and unpack it there. Returns its
/// `head.json` and the page files in position order.
pub(crate) async fn fetch(url: &str, dir: &Path) -> Result<(SyncHead, Vec<(u64, PathBuf)>)> {
    let (base, name) = url
        .rsplit_once('/')
        .ok_or_else(|| anyhow!("invalid archive URL {url}"))?;
    let client = client()?;
    let mut sums = Vec::new();
    download(&client, &format!("{base}/SHA256SUMS"), &mut sums, 1 << 16).await?;
    let expected = String::from_utf8_lossy(&sums)
        .lines()
        .find_map(|line| {
            let (hash, file) = line.split_once(char::is_whitespace)?;
            (file.trim().trim_start_matches('*') == name).then(|| hash.to_ascii_lowercase())
        })
        .ok_or_else(|| anyhow!("{base}/SHA256SUMS does not list {name}"))?;

    std::fs::create_dir_all(dir)?;
    let tarball = dir.join(name);
    let mut file = BufWriter::new(File::create(&tarball)?);
    let (digest, bytes) = download(&client, url, &mut file, MAX_DOWNLOAD_BYTES).await?;
    file.flush()?;
    drop(file);
    if digest != expected {
        bail!("{name} has SHA-256 {digest}, but SHA256SUMS lists {expected}");
    }
    tracing::info!(
        bytes,
        "chain archive downloaded; SHA-256 matches SHA256SUMS"
    );

    let unpack_dir = dir.to_owned();
    tokio::task::spawn_blocking(move || unpack(&tarball, &unpack_dir)).await??;
    let head: SyncHead = serde_json::from_slice(&std::fs::read(dir.join("head.json"))?)
        .context("invalid head.json in the archive")?;
    let mut pages = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if let Some(position) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(page_position)
        {
            pages.push((position, path));
        }
    }
    pages.sort();
    Ok((head, pages))
}

/// The archive's head, published next to it as `anet-mainnet-head.json`. Read
/// before the archive itself, only to show how many blocks the first sync
/// will verify; the head inside the archive is the one that is checked.
pub(crate) async fn fetch_head(url: &str) -> Result<SyncHead> {
    let (base, _) = url
        .rsplit_once('/')
        .ok_or_else(|| anyhow!("invalid archive URL {url}"))?;
    let mut bytes = Vec::new();
    download(
        &client()?,
        &format!("{base}/anet-mainnet-head.json"),
        &mut bytes,
        1 << 16,
    )
    .await?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .read_timeout(Duration::from_secs(60))
        .user_agent(concat!("anet-node/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

/// Stream `url` into `sink`, at most `cap` bytes. Returns the SHA-256 (hex)
/// and the length.
async fn download(
    client: &reqwest::Client,
    url: &str,
    sink: &mut impl Write,
    cap: u64,
) -> Result<(String, u64)> {
    let result = async {
        let mut response = client.get(url).send().await?.error_for_status()?;
        let mut hasher = Sha256::new();
        let mut bytes = 0_u64;
        while let Some(chunk) = response.chunk().await? {
            bytes += chunk.len() as u64;
            if bytes > cap {
                bail!("larger than {cap} bytes");
            }
            hasher.update(&chunk);
            sink.write_all(&chunk)?;
        }
        Ok((hex::encode(hasher.finalize()), bytes))
    };
    result.await.with_context(|| format!("GET {url} failed"))
}

/// The position of a page file (`page-000256.json` holds positions 256..).
fn page_position(name: &str) -> Option<u64> {
    let digits = name.strip_prefix("page-")?.strip_suffix(".json")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// Unpack `head.json` and the pages from a gzip-compressed tar archive into
/// `dir`, one entry at a time. Other entries are skipped, so no path from the
/// archive is ever used to name a file.
fn unpack(tarball: &Path, dir: &Path) -> Result<()> {
    let mut input = GzDecoder::new(BufReader::new(File::open(tarball)?)).take(MAX_UNPACKED_BYTES);
    let mut header = [0_u8; 512];
    loop {
        input
            .read_exact(&mut header)
            .context("the archive is truncated or larger than allowed")?;
        if header.iter().all(|byte| *byte == 0) {
            return Ok(());
        }
        let size_field = std::str::from_utf8(&header[124..136])?;
        let size = u64::from_str_radix(size_field.trim_matches(['\0', ' ']), 8)
            .context("invalid entry size in the archive")?;
        let name_end = header[..100]
            .iter()
            .position(|byte| *byte == 0)
            .unwrap_or(100);
        let name = std::str::from_utf8(&header[..name_end]).unwrap_or_default();
        let name = name.strip_prefix("./").unwrap_or(name);
        let regular = matches!(header[156], b'0' | 0);
        let mut entry = (&mut input).take(size.div_ceil(512) * 512);
        if regular && (name == "head.json" || page_position(name).is_some()) {
            let copied = io::copy(
                &mut (&mut entry).take(size),
                &mut File::create(dir.join(name))?,
            )?;
            if copied != size {
                bail!("the archive is truncated at {name}");
            }
        }
        io::copy(&mut entry, &mut io::sink())?;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write;

    use super::{page_position, unpack};

    /// A gzip-compressed tar archive of `(name, type flag, contents)` entries.
    pub(crate) fn tar_gz(entries: &[(&str, u8, &[u8])], truncate_at: Option<usize>) -> Vec<u8> {
        let mut archive = Vec::new();
        for (name, kind, body) in entries {
            let mut header = [0_u8; 512];
            header[..name.len()].copy_from_slice(name.as_bytes());
            header[124..135].copy_from_slice(format!("{:011o}", body.len()).as_bytes());
            header[156] = *kind;
            archive.extend_from_slice(&header);
            archive.extend_from_slice(body);
            archive.resize(archive.len().div_ceil(512) * 512, 0);
        }
        archive.extend_from_slice(&[0; 1024]);
        archive.truncate(truncate_at.unwrap_or(archive.len()));
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gz.write_all(&archive).unwrap();
        gz.finish().unwrap()
    }

    #[test]
    fn unpacks_only_the_head_and_pages() {
        let entries: [(&str, u8, &[u8]); 6] = [
            ("./", b'5', b""),
            ("./page-000256.json", b'0', b"[2]"),
            ("./genesis.json", b'0', b"{}"),
            ("./../evil.json", b'0', b"x"),
            ("./head.json", b'0', b"{}"),
            ("./page-000000.json", b'0', &[b' '; 700]),
        ];
        let dir = std::env::temp_dir().join(format!("anet-archive-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tarball = dir.join("history.tar.gz");
        std::fs::write(&tarball, tar_gz(&entries, None)).unwrap();

        unpack(&tarball, &dir).unwrap();
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "head.json",
                "history.tar.gz",
                "page-000000.json",
                "page-000256.json"
            ]
        );
        assert_eq!(
            std::fs::read(dir.join("page-000000.json")).unwrap().len(),
            700
        );
        assert_eq!(std::fs::read(dir.join("page-000256.json")).unwrap(), b"[2]");

        // A truncated archive is an error, not a shorter history.
        std::fs::write(&tarball, tar_gz(&entries, Some(1300))).unwrap();
        assert!(unpack(&tarball, &dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(page_position("page-047360.json"), Some(47_360));
        assert_eq!(page_position("page-.json"), None);
        assert_eq!(page_position("page-1/2.json"), None);
    }
}
