use orchestrator_protocol::{PlatformAsset, UpdateManifest};
use orchestrator_updater::{
    PRODUCTION_PUBLIC_KEY_BASE64, generate_keypair, public_key_from_secret_b64, sign_file,
    verify_file,
};
use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> &'static str {
    "\
Usage: updater-sign <command> [options]

Commands:
  keygen
      Generate a new Ed25519 keypair (base64 secret + public key).

  pubkey [--key <secret-b64>]
      Derive the base64 public key from --key or UPDATER_SIGNING_KEY env var.

  sign --file <path> [--key <secret-b64>] [--json]
      Compute SHA-256 and Ed25519 signature for an archive file.

  manifest --version <semver> --tag <tag> --pub-date <rfc3339>
           --platform <target> --file <archive-path> --url <archive-url>
           [--dmg-url <dmg-url>] [--notes-file <md-path>] [--notes <text>]
           --output <latest.json> [--key <secret-b64>]
      Sign an archive and write (or merge into) a latest.json manifest.

  verify --file <archive-path> --manifest <latest.json> --platform <target> (--pubkey <public-b64> | --embedded)
      Verify an archive against latest.json and an Ed25519 public key (or the compiled-in production key)."
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let Some(cmd) = args.next() else {
        eprintln!("{}", usage());
        return Err("missing command".to_string());
    };

    let rest: Vec<String> = args.collect();
    match cmd.as_str() {
        "-h" | "--help" | "help" => {
            println!("{}", usage());
            Ok(())
        }
        "keygen" => cmd_keygen(),
        "pubkey" => cmd_pubkey(&rest),
        "sign" => cmd_sign(&rest),
        "manifest" => cmd_manifest(&rest),
        "verify" => cmd_verify(&rest),
        other => Err(format!("unknown command '{other}'\n\n{}", usage())),
    }
}

fn cmd_keygen() -> Result<(), String> {
    let (secret, public) = generate_keypair();
    println!("UPDATER_SIGNING_KEY={secret}");
    println!("PUBLIC_KEY={public}");
    eprintln!();
    eprintln!("Keep UPDATER_SIGNING_KEY private (GitHub Actions secret only — NEVER commit it).");
    eprintln!("Embed PUBLIC_KEY into PRODUCTION_PUBLIC_KEY_BASE64 in crates/orchestrator-updater/src/crypto.rs.");
    Ok(())
}

fn cmd_pubkey(args: &[String]) -> Result<(), String> {
    let flags = parse_flags(args)?;
    let secret = resolve_secret_key(&flags)?;
    let public = public_key_from_secret_b64(&secret).map_err(|e| e.to_string())?;
    println!("{public}");
    Ok(())
}

fn cmd_sign(args: &[String]) -> Result<(), String> {
    let flags = parse_flags(args)?;
    let file = PathBuf::from(require_flag(&flags, "--file")?);
    let secret = resolve_secret_key(&flags)?;
    let (sha256, signature) = sign_file(&file, &secret).map_err(|e| e.to_string())?;

    if flags.contains_key("--json") {
        let json = serde_json::json!({
            "file": file.display().to_string(),
            "sha256": sha256,
            "signature": signature,
        });
        println!(
            "{}",
            serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?
        );
    } else {
        println!("sha256={sha256}");
        println!("signature={signature}");
    }
    Ok(())
}

fn cmd_manifest(args: &[String]) -> Result<(), String> {
    let flags = parse_flags(args)?;
    let version = require_flag(&flags, "--version")?.trim_start_matches('v').to_string();
    let tag = require_flag(&flags, "--tag")?.to_string();
    let pub_date = require_flag(&flags, "--pub-date")?.to_string();
    let platform = require_flag(&flags, "--platform")?.to_string();
    let file = PathBuf::from(require_flag(&flags, "--file")?);
    let url = require_flag(&flags, "--url")?.to_string();
    let output = PathBuf::from(require_flag(&flags, "--output")?);
    let dmg_url = flags.get("--dmg-url").cloned().filter(|s| !s.trim().is_empty());

    let notes = if let Some(notes_file) = flags.get("--notes-file") {
        fs::read_to_string(notes_file)
            .map_err(|e| format!("failed to read notes file '{notes_file}': {e}"))?
    } else {
        flags.get("--notes").cloned().unwrap_or_default()
    };

    let secret = resolve_secret_key(&flags)?;
    let (sha256, signature) = sign_file(&file, &secret).map_err(|e| e.to_string())?;

    let mut platforms = if output.exists() {
        let existing_raw = fs::read_to_string(&output)
            .map_err(|e| format!("failed to read existing manifest '{}': {e}", output.display()))?;
        let existing: UpdateManifest = serde_json::from_str(&existing_raw)
            .map_err(|e| format!("failed to parse existing manifest '{}': {e}", output.display()))?;
        if existing.version == version {
            existing.platforms
        } else {
            BTreeMap::new()
        }
    } else {
        BTreeMap::new()
    };

    platforms.insert(
        platform,
        PlatformAsset {
            url,
            dmg_url,
            sha256,
            signature,
        },
    );

    let manifest = UpdateManifest {
        version,
        tag,
        pub_date,
        notes,
        platforms,
    };

    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory '{}': {e}", parent.display()))?;
    }

    let rendered = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    fs::write(&output, format!("{rendered}\n"))
        .map_err(|e| format!("failed to write '{}': {e}", output.display()))?;

    println!("Wrote manifest: {}", output.display());
    Ok(())
}

fn cmd_verify(args: &[String]) -> Result<(), String> {
    let flags = parse_flags(args)?;
    let file = PathBuf::from(require_flag(&flags, "--file")?);
    let manifest_path = PathBuf::from(require_flag(&flags, "--manifest")?);
    let platform = require_flag(&flags, "--platform")?;
    let pubkey = if flags.contains_key("--embedded") {
        PRODUCTION_PUBLIC_KEY_BASE64
    } else {
        require_flag(&flags, "--pubkey")?
    };

    let raw = fs::read_to_string(&manifest_path)
        .map_err(|e| format!("failed to read manifest '{}': {e}", manifest_path.display()))?;
    let manifest: UpdateManifest = serde_json::from_str(&raw)
        .map_err(|e| format!("failed to parse manifest '{}': {e}", manifest_path.display()))?;

    let asset = manifest
        .platforms
        .get(platform)
        .ok_or_else(|| format!("platform '{platform}' not found in manifest"))?;

    verify_file(&file, &asset.sha256, &asset.signature, pubkey).map_err(|e| e.to_string())?;
    println!(
        "Verified '{}' for {} v{} (SHA-256 + Ed25519 OK)",
        file.display(),
        platform,
        manifest.version
    );
    Ok(())
}

fn resolve_secret_key(flags: &BTreeMap<String, String>) -> Result<String, String> {
    if let Some(key) = flags.get("--key")
        && !key.trim().is_empty()
    {
        return Ok(key.trim().to_string());
    }
    env::var("UPDATER_SIGNING_KEY")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            "missing signing key: pass --key <secret-b64> or set UPDATER_SIGNING_KEY".to_string()
        })
}

fn parse_flags(args: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if !arg.starts_with("--") {
            return Err(format!("unexpected positional argument: '{arg}'"));
        }
        if arg == "--json" || arg == "--embedded" {
            map.insert(arg.clone(), "true".to_string());
            i += 1;
            continue;
        }
        let val = args
            .get(i + 1)
            .ok_or_else(|| format!("missing value for flag '{arg}'"))?;
        map.insert(arg.clone(), val.clone());
        i += 2;
    }
    Ok(map)
}

fn require_flag<'a>(flags: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str, String> {
    flags
        .get(name)
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing required flag {name}"))
}
