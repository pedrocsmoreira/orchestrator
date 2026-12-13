use orchestrator_protocol::{PlatformAsset, UpdateManifest};
use orchestrator_updater::{
    CheckOutcome, UpdateClient, UpdaterConfig, UpdaterError, generate_keypair, sha256_hex,
    sign_bytes,
};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[derive(Clone)]
enum MockResponse {
    Ok {
        content_type: &'static str,
        body: Vec<u8>,
    },
    Redirect {
        location: String,
    },
    NotFound,
}

async fn spawn_mock_server(routes: HashMap<String, MockResponse>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind local mock HTTP server");
    let addr = listener.local_addr().unwrap();
    let routes = Arc::new(routes);

    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = match stream.read(&mut buf).await {
                    Ok(n) if n > 0 => n,
                    _ => return,
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");

                let response = match routes.get(path) {
                    Some(MockResponse::Ok { content_type, body }) => {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let mut full = header.into_bytes();
                        full.extend_from_slice(body);
                        full
                    }
                    Some(MockResponse::Redirect { location }) => format!(
                        "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .into_bytes(),
                    Some(MockResponse::NotFound) | None => b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nNot Found".to_vec(),
                };

                let _ = stream.write_all(&response).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    format!("http://{addr}")
}

fn signed_manifest(
    version: &str,
    archive_url: &str,
    archive_bytes: &[u8],
    secret_key_b64: &str,
    platform: &str,
) -> UpdateManifest {
    let sha256 = sha256_hex(archive_bytes);
    let signature = sign_bytes(archive_bytes, secret_key_b64).expect("sign archive");
    let mut platforms = BTreeMap::new();
    platforms.insert(
        platform.to_string(),
        PlatformAsset {
            url: archive_url.to_string(),
            dmg_url: Some(format!("{archive_url}.dmg")),
            sha256,
            signature,
        },
    );

    UpdateManifest {
        version: version.to_string(),
        tag: format!("v{version}"),
        pub_date: "2026-12-15T10:00:00Z".to_string(),
        notes: "### Features\n- Automatic updates!\n".to_string(),
        platforms,
    }
}

#[tokio::test]
async fn follows_redirect_detects_update_and_verifies_signed_archive() {
    let (secret, public) = generate_keypair();
    let archive_bytes = b"fake-tar-gz-payload-for-orchestrator-v0.3.0".to_vec();

    // First spin up a dummy listener? We need the base URL inside the manifest,
    // so let's bind manually or point archive URL to relative redirect via second pass.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let manifest = signed_manifest(
        "0.3.0",
        &format!("{base_url}/releases/download/v0.3.0/app.tar.gz"),
        &archive_bytes,
        &secret,
        "macos-arm64",
    );
    let manifest_json = serde_json::to_vec(&manifest).unwrap();

    let mut routes = HashMap::new();
    routes.insert(
        "/releases/latest/download/latest.json".to_string(),
        MockResponse::Redirect {
            location: format!("{base_url}/cdn/v0.3.0/latest.json"),
        },
    );
    routes.insert(
        "/cdn/v0.3.0/latest.json".to_string(),
        MockResponse::Ok {
            content_type: "application/json",
            body: manifest_json,
        },
    );
    routes.insert(
        "/releases/download/v0.3.0/app.tar.gz".to_string(),
        MockResponse::Redirect {
            location: format!("{base_url}/objects/app.tar.gz"),
        },
    );
    routes.insert(
        "/objects/app.tar.gz".to_string(),
        MockResponse::Ok {
            content_type: "application/gzip",
            body: archive_bytes.clone(),
        },
    );

    let routes = Arc::new(routes);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = match stream.read(&mut buf).await {
                    Ok(n) if n > 0 => n,
                    _ => return,
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let response = match routes.get(path) {
                    Some(MockResponse::Ok { content_type, body }) => {
                        let header = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let mut full = header.into_bytes();
                        full.extend_from_slice(body);
                        full
                    }
                    Some(MockResponse::Redirect { location }) => format!(
                        "HTTP/1.1 302 Found\r\nLocation: {location}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                    )
                    .into_bytes(),
                    _ => b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_vec(),
                };
                let _ = stream.write_all(&response).await;
                let _ = stream.shutdown().await;
            });
        }
    });

    let client = UpdateClient::new(UpdaterConfig {
        feed_url: format!("{base_url}/releases/latest/download/latest.json"),
        public_key_b64: public,
        current_version: "0.2.0".to_string(),
        platform: "macos-arm64".to_string(),
        request_timeout: Duration::from_secs(5),
    })
    .unwrap();

    let outcome = client.check_for_update().await.expect("check should succeed");
    let update = match outcome {
        CheckOutcome::UpdateAvailable(info) => info,
        other => panic!("expected UpdateAvailable, got {other:?}"),
    };
    assert_eq!(update.version, "0.3.0");
    assert_eq!(update.tag, "v0.3.0");
    assert!(update.notes.contains("Automatic updates!"));

    let downloaded = client
        .fetch_and_verify_bytes(&update)
        .await
        .expect("signed archive should verify");
    assert_eq!(downloaded, archive_bytes);
}

#[tokio::test]
async fn reports_up_to_date_when_running_same_or_newer_version() {
    let (secret, public) = generate_keypair();
    let manifest = signed_manifest(
        "0.2.0",
        "http://127.0.0.1/unused.tar.gz",
        b"payload",
        &secret,
        "macos-arm64",
    );

    let mut routes = HashMap::new();
    routes.insert(
        "/latest.json".to_string(),
        MockResponse::Ok {
            content_type: "application/json",
            body: serde_json::to_vec(&manifest).unwrap(),
        },
    );
    let base_url = spawn_mock_server(routes).await;

    for current in ["0.2.0", "0.3.0"] {
        let client = UpdateClient::new(UpdaterConfig {
            feed_url: format!("{base_url}/latest.json"),
            public_key_b64: public.clone(),
            current_version: current.to_string(),
            platform: "macos-arm64".to_string(),
            request_timeout: Duration::from_secs(5),
        })
        .unwrap();

        let outcome = client.check_for_update().await.unwrap();
        assert_eq!(
            outcome,
            CheckOutcome::UpToDate {
                current_version: current.to_string(),
                latest_version: "0.2.0".to_string(),
            }
        );
    }
}

#[tokio::test]
async fn rejects_tampered_archive_even_if_sha256_is_recomputed() {
    let (secret, public) = generate_keypair();
    let legit_bytes = b"legitimate-orchestrator-release".to_vec();
    let tampered_bytes = b"evil-repacked-orchestrator-release".to_vec();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    // Attacker replaces both the archive AND the sha256 in latest.json,
    // keeping the original Ed25519 signature (because they don't hold the secret key).
    let mut manifest = signed_manifest(
        "0.3.0",
        &format!("{base_url}/app.tar.gz"),
        &legit_bytes,
        &secret,
        "macos-arm64",
    );
    manifest
        .platforms
        .get_mut("macos-arm64")
        .unwrap()
        .sha256 = sha256_hex(&tampered_bytes);

    let mut routes = HashMap::new();
    routes.insert(
        "/latest.json".to_string(),
        MockResponse::Ok {
            content_type: "application/json",
            body: serde_json::to_vec(&manifest).unwrap(),
        },
    );
    routes.insert(
        "/app.tar.gz".to_string(),
        MockResponse::Ok {
            content_type: "application/gzip",
            body: tampered_bytes,
        },
    );

    let routes = Arc::new(routes);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = match stream.read(&mut buf).await {
                    Ok(n) if n > 0 => n,
                    _ => return,
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                if let Some(MockResponse::Ok { content_type, body }) = routes.get(path) {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let mut full = header.into_bytes();
                    full.extend_from_slice(body);
                    let _ = stream.write_all(&full).await;
                }
                let _ = stream.shutdown().await;
            });
        }
    });

    let client = UpdateClient::new(UpdaterConfig {
        feed_url: format!("{base_url}/latest.json"),
        public_key_b64: public,
        current_version: "0.1.0".to_string(),
        platform: "macos-arm64".to_string(),
        request_timeout: Duration::from_secs(5),
    })
    .unwrap();

    let CheckOutcome::UpdateAvailable(update) = client.check_for_update().await.unwrap() else {
        panic!("expected update");
    };

    let err = client.fetch_and_verify_bytes(&update).await.unwrap_err();
    assert!(matches!(err, UpdaterError::SignatureVerificationFailed));
}

#[tokio::test]
async fn handles_unsupported_platform_http_errors_and_offline() {
    let (secret, public) = generate_keypair();
    let manifest = signed_manifest(
        "0.3.0",
        "http://127.0.0.1/linux.tar.gz",
        b"linux-payload",
        &secret,
        "linux-x86_64",
    );

    let mut routes = HashMap::new();
    routes.insert(
        "/latest.json".to_string(),
        MockResponse::Ok {
            content_type: "application/json",
            body: serde_json::to_vec(&manifest).unwrap(),
        },
    );
    routes.insert("/missing.json".to_string(), MockResponse::NotFound);
    routes.insert(
        "/bad.json".to_string(),
        MockResponse::Ok {
            content_type: "application/json",
            body: b"{ not valid json".to_vec(),
        },
    );
    let base_url = spawn_mock_server(routes).await;

    // Unsupported platform
    let client = UpdateClient::new(UpdaterConfig {
        feed_url: format!("{base_url}/latest.json"),
        public_key_b64: public.clone(),
        current_version: "0.1.0".to_string(),
        platform: "macos-arm64".to_string(),
        request_timeout: Duration::from_secs(5),
    })
    .unwrap();
    let err = client.check_for_update().await.unwrap_err();
    assert!(matches!(err, UpdaterError::UnsupportedPlatform(p) if p == "macos-arm64"));

    // HTTP 404
    let client_404 = UpdateClient::new(UpdaterConfig {
        feed_url: format!("{base_url}/missing.json"),
        public_key_b64: public.clone(),
        current_version: "0.1.0".to_string(),
        platform: "macos-arm64".to_string(),
        request_timeout: Duration::from_secs(5),
    })
    .unwrap();
    let err = client_404.check_for_update().await.unwrap_err();
    assert!(matches!(err, UpdaterError::HttpStatus { status: 404, .. }));

    // Malformed JSON
    let client_bad = UpdateClient::new(UpdaterConfig {
        feed_url: format!("{base_url}/bad.json"),
        public_key_b64: public.clone(),
        current_version: "0.1.0".to_string(),
        platform: "macos-arm64".to_string(),
        request_timeout: Duration::from_secs(5),
    })
    .unwrap();
    let err = client_bad.check_for_update().await.unwrap_err();
    assert!(matches!(err, UpdaterError::InvalidManifest(_)));

    // Unreachable port (offline simulation)
    let client_offline = UpdateClient::new(UpdaterConfig {
        feed_url: "http://127.0.0.1:1/latest.json".to_string(),
        public_key_b64: public,
        current_version: "0.1.0".to_string(),
        platform: "macos-arm64".to_string(),
        request_timeout: Duration::from_secs(2),
    })
    .unwrap();
    let err = client_offline.check_for_update().await.unwrap_err();
    assert!(matches!(err, UpdaterError::Network(_)));
}

fn build_sample_app_tar_gz(version: &str) -> Vec<u8> {
    use flate2::Compression;
    use flate2::write::GzEncoder;

    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    {
        let mut builder = tar::Builder::new(&mut encoder);
        let plist = format!("<plist><string>{version}</string></plist>");
        let mut h1 = tar::Header::new_gnu();
        h1.set_size(plist.len() as u64);
        h1.set_mode(0o644);
        h1.set_cksum();
        builder
            .append_data(
                &mut h1,
                "Orchestrator.app/Contents/Info.plist",
                plist.as_bytes(),
            )
            .unwrap();

        let bin = format!("#!/bin/sh\necho Orchestrator {version}\n");
        let mut h2 = tar::Header::new_gnu();
        h2.set_size(bin.len() as u64);
        h2.set_mode(0o755);
        h2.set_cksum();
        builder
            .append_data(
                &mut h2,
                "Orchestrator.app/Contents/MacOS/orchestrator-app",
                bin.as_bytes(),
            )
            .unwrap();
        builder.finish().unwrap();
    }
    encoder.finish().unwrap()
}

#[tokio::test]
async fn streams_signed_app_tarball_emits_progress_verifies_and_stages_bundle() {
    let (secret, public) = generate_keypair();
    let tarball = build_sample_app_tar_gz("0.4.0");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let manifest = signed_manifest(
        "0.4.0",
        &format!("{base_url}/Orchestrator-v0.4.0-macos-arm64.app.tar.gz"),
        &tarball,
        &secret,
        "macos-arm64",
    );

    let mut routes = HashMap::new();
    routes.insert(
        "/latest.json".to_string(),
        MockResponse::Ok {
            content_type: "application/json",
            body: serde_json::to_vec(&manifest).unwrap(),
        },
    );
    routes.insert(
        "/Orchestrator-v0.4.0-macos-arm64.app.tar.gz".to_string(),
        MockResponse::Ok {
            content_type: "application/gzip",
            body: tarball.clone(),
        },
    );

    let routes = Arc::new(routes);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = match stream.read(&mut buf).await {
                    Ok(n) if n > 0 => n,
                    _ => return,
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                if let Some(MockResponse::Ok { content_type, body }) = routes.get(path) {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let mut full = header.into_bytes();
                    full.extend_from_slice(body);
                    let _ = stream.write_all(&full).await;
                }
                let _ = stream.shutdown().await;
            });
        }
    });

    let client = UpdateClient::new(UpdaterConfig {
        feed_url: format!("{base_url}/latest.json"),
        public_key_b64: public,
        current_version: "0.1.0".to_string(),
        platform: "macos-arm64".to_string(),
        request_timeout: Duration::from_secs(5),
    })
    .unwrap();

    let CheckOutcome::UpdateAvailable(update) = client.check_for_update().await.unwrap() else {
        panic!("expected update available");
    };

    let updates_root = std::env::temp_dir().join(format!(
        "orchestrator-updater-stream-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&updates_root);

    let mut progress_events = Vec::new();
    let mut verifying_called = false;

    let staged = client
        .download_and_stage(
            &update,
            &updates_root,
            |p| progress_events.push(p),
            || verifying_called = true,
        )
        .await
        .expect("download_and_stage should succeed");

    assert!(verifying_called);
    assert!(!progress_events.is_empty());
    assert_eq!(
        progress_events.last().unwrap().bytes_downloaded,
        tarball.len() as u64
    );
    assert_eq!(
        progress_events.last().unwrap().total_bytes,
        Some(tarball.len() as u64)
    );
    assert!(staged.staged_app_path.join("Contents/Info.plist").is_file());
    assert!(
        std::fs::read_to_string(staged.staged_app_path.join("Contents/Info.plist"))
            .unwrap()
            .contains("0.4.0")
    );

    let _ = std::fs::remove_dir_all(&updates_root);
}

#[tokio::test]
async fn deletes_tampered_tarball_immediately_on_verification_failure() {
    let (secret, public) = generate_keypair();
    let legit = build_sample_app_tar_gz("0.4.0");
    let tampered = build_sample_app_tar_gz("0.4.0-evil");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base_url = format!("http://{addr}");

    let mut manifest = signed_manifest(
        "0.4.0",
        &format!("{base_url}/app.tar.gz"),
        &legit,
        &secret,
        "macos-arm64",
    );
    // Attacker updates sha256 to match tampered bytes, but cannot forge Ed25519 signature.
    manifest
        .platforms
        .get_mut("macos-arm64")
        .unwrap()
        .sha256 = sha256_hex(&tampered);

    let mut routes = HashMap::new();
    routes.insert(
        "/latest.json".to_string(),
        MockResponse::Ok {
            content_type: "application/json",
            body: serde_json::to_vec(&manifest).unwrap(),
        },
    );
    routes.insert(
        "/app.tar.gz".to_string(),
        MockResponse::Ok {
            content_type: "application/gzip",
            body: tampered,
        },
    );

    let routes = Arc::new(routes);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let routes = Arc::clone(&routes);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = match stream.read(&mut buf).await {
                    Ok(n) if n > 0 => n,
                    _ => return,
                };
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                if let Some(MockResponse::Ok { content_type, body }) = routes.get(path) {
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let mut full = header.into_bytes();
                    full.extend_from_slice(body);
                    let _ = stream.write_all(&full).await;
                }
                let _ = stream.shutdown().await;
            });
        }
    });

    let client = UpdateClient::new(UpdaterConfig {
        feed_url: format!("{base_url}/latest.json"),
        public_key_b64: public,
        current_version: "0.1.0".to_string(),
        platform: "macos-arm64".to_string(),
        request_timeout: Duration::from_secs(5),
    })
    .unwrap();

    let CheckOutcome::UpdateAvailable(update) = client.check_for_update().await.unwrap() else {
        panic!("expected update");
    };

    let updates_root = std::env::temp_dir().join(format!(
        "orchestrator-updater-tamper-cleanup-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&updates_root);

    let err = client
        .download_and_stage(&update, &updates_root, |_| {}, || {})
        .await
        .unwrap_err();
    assert!(matches!(err, UpdaterError::SignatureVerificationFailed));

    // Unverified archive must be deleted and no staged directory created.
    assert!(!updates_root.join("0.4.0/archive.tar.gz").exists());
    assert!(!updates_root.join("0.4.0/staged").exists());

    let _ = std::fs::remove_dir_all(&updates_root);
}
