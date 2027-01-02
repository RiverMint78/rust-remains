//! Read the required DLC files in manifest order. Hash differences flag updates.
use crate::swf;
use anyhow::{Context as _, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
};

const REFERENCE: &[u8] = include_bytes!("../../../original/manifests/steam-27780822.csv");

pub fn resolve(path: &Path) -> Result<PathBuf> {
    for dir in ["", "steamapps/common/Remains", "common/Remains", "Remains"] {
        let base = path.join(dir);
        for folder in [base.join("DLC"), base] {
            if folder.join("pfeUI.swf").is_file() {
                return Ok(std::path::absolute(folder)?);
            }
        }
    }
    anyhow::bail!("no Remains DLC under {}", path.display())
}

pub fn manifest(path: &Path) -> Result<Vec<u8>> {
    let mut manifest = csv::Writer::from_writer(Vec::new());
    manifest.write_record(["path", "bytes", "sha256"])?;
    let mut count = 0;
    for record in csv::Reader::from_reader(REFERENCE).records() {
        let row = record?;
        let name = row[0]
            .strip_prefix("DLC/")
            .context("invalid DLC manifest path")?;
        let bytes = fs::read(path.join(name)).with_context(|| format!("reading {name}"))?;
        ensure!(!bytes.is_empty(), "empty source {name}");
        let hash: String = Sha256::digest(&bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        manifest.serialize((&row[0], bytes.len(), &hash))?;
        count += 1;
        if hash == row[2] {
            continue;
        }
        eprintln!("Changed since reference build: {name}");
        if name.ends_with(".swf") && name != "pfeUI.swf" {
            swf::unpack(bytes).with_context(|| name.to_string())?;
        } else if name.ends_with(".xml") && !name.starts_with("Rooms/") {
            roxmltree::Document::parse(std::str::from_utf8(&bytes)?)
                .with_context(|| name.to_string())?;
        }
    }
    println!("Read {count} files from {}", path.display());
    Ok(manifest.into_inner()?)
}
