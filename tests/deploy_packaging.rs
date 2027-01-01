// Copyright 2026 Tree xie.
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
// http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! Validation tests for Zedis Web private deployment packages, offline
//! bundling, workflow supply-chain controls, and bridge CLI documentation.

use std::fs;
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read_repo_file(rel: &str) -> String {
    let path = repo_root().join(rel);
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

fn workspace_version() -> String {
    let raw = read_repo_file("Cargo.toml");
    let parsed: toml::Table = toml::from_str(&raw).expect("Cargo.toml must parse as TOML");
    parsed
        .get("workspace")
        .and_then(|v| v.as_table())
        .and_then(|ws| ws.get("package"))
        .and_then(|v| v.as_table())
        .and_then(|pkg| pkg.get("version"))
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .expect("Cargo.toml [workspace.package].version must exist")
}

#[test]
fn compose_files_define_hardened_postgres_and_zedis_web() {
    let version = workspace_version();
    let compose = read_repo_file("deploy/compose/docker-compose.yml");
    let env_example = read_repo_file("deploy/compose/.env.example");

    for needle in [
        "postgres:16-alpine",
        &format!("vicanso/zedis-web:{version}"),
        "pg_isready",
        "/v1/health",
        "/v1/ready",
        "/data",
        "master.key",
        "cap_drop:",
        "- ALL",
        "no-new-privileges:true",
        "read_only: true",
        "65532:65532",
        "ZEDIS_CONFIG_DIR: /data",
        "ZEDIS_BRIDGE_STORE:",
        "ZEDIS_BRIDGE_BASE_PATH",
        "traefik.enable:",
        "zedis_bridge",
    ] {
        assert!(
            compose.contains(needle),
            "deploy/compose/docker-compose.yml missing `{needle}`"
        );
    }

    for needle in [
        &format!("ZEDIS_IMAGE=vicanso/zedis-web:{version}"),
        "POSTGRES_USER=",
        "POSTGRES_PASSWORD=",
        "POSTGRES_DB=",
        "ZEDIS_BRIDGE_BASE_PATH=",
        "ZEDIS_BRIDGE_SETUP_TOKEN=",
        "ZEDIS_BRIDGE_AUDIT_RETENTION_DAYS=365",
    ] {
        assert!(
            env_example.contains(needle),
            "deploy/compose/.env.example missing `{needle}`"
        );
    }
}

#[test]
fn systemd_unit_and_env_enforce_hardening() {
    let unit = read_repo_file("deploy/systemd/zedis-bridge.service");
    let env_example = read_repo_file("deploy/systemd/zedis-bridge.env.example");

    for directive in [
        "User=zedis",
        "Group=zedis",
        "NoNewPrivileges=true",
        "ProtectSystem=strict",
        "ProtectHome=true",
        "PrivateTmp=true",
        "ReadWritePaths=/var/lib/zedis-bridge",
        "UMask=0077",
        "EnvironmentFile=-/etc/zedis-bridge/zedis-bridge.env",
        "MemoryDenyWriteExecute=true",
        "ExecStart=/usr/local/bin/zedis-bridge",
        "ZEDIS_CONFIG_DIR=/var/lib/zedis-bridge",
    ] {
        assert!(
            unit.contains(directive),
            "deploy/systemd/zedis-bridge.service missing `{directive}`"
        );
    }

    for var in [
        "ZEDIS_CONFIG_DIR=/var/lib/zedis-bridge",
        "RUST_LOG=info",
        "ZEDIS_BRIDGE_BASE_PATH",
        "ZEDIS_BRIDGE_STORE",
        "ZEDIS_BRIDGE_SETUP_TOKEN",
        "ZEDIS_BRIDGE_AUDIT_LOG",
        "ZEDIS_BRIDGE_TRUSTED_HEADER",
        "ZEDIS_BRIDGE_TRUSTED_PROXY",
    ] {
        assert!(
            env_example.contains(var),
            "deploy/systemd/zedis-bridge.env.example missing `{var}`"
        );
    }
}

#[test]
fn helm_chart_matches_workspace_version_and_supports_both_modes() {
    let version = workspace_version();
    let root = repo_root().join("deploy/helm/zedis-web");
    let required_files = [
        "Chart.yaml",
        "values.yaml",
        "templates/_helpers.tpl",
        "templates/deployment.yaml",
        "templates/service.yaml",
        "templates/ingress.yaml",
        "templates/secret.yaml",
        "templates/pvc.yaml",
        "templates/serviceaccount.yaml",
    ];
    for rel in required_files {
        let path = root.join(rel);
        assert!(path.is_file(), "missing Helm chart file: {}", path.display());
    }

    let chart = read_repo_file("deploy/helm/zedis-web/Chart.yaml");
    assert!(chart.contains("apiVersion: v2"), "Chart.yaml must use apiVersion: v2");
    assert!(chart.contains("name: zedis-web"), "Chart.yaml must name zedis-web");
    assert!(
        chart.contains(&format!("version: {version}")),
        "Chart.yaml version must match workspace version {version}"
    );
    assert!(
        chart.contains(&format!("appVersion: \"{version}\"")),
        "Chart.yaml appVersion must match workspace version {version}"
    );

    let values = read_repo_file("deploy/helm/zedis-web/values.yaml");
    for needle in [
        "replicaCount:",
        "podSecurityContext:",
        "runAsNonRoot: true",
        "securityContext:",
        "readOnlyRootFilesystem: true",
        "resources:",
        "requests:",
        "limits:",
        "basePath:",
        "store:",
        "masterKey:",
        "persistence:",
        "livenessProbe:",
        "readinessProbe:",
    ] {
        assert!(values.contains(needle), "values.yaml missing `{needle}`");
    }

    let helpers = read_repo_file("deploy/helm/zedis-web/templates/_helpers.tpl");
    assert!(
        helpers.contains("/v1/health"),
        "_helpers.tpl missing /v1/health probe path"
    );
    assert!(
        helpers.contains("/v1/ready"),
        "_helpers.tpl missing /v1/ready probe path"
    );
    assert!(
        helpers.contains("zedis-web.basePath"),
        "_helpers.tpl missing basePath helper"
    );

    let deployment = read_repo_file("deploy/helm/zedis-web/templates/deployment.yaml");
    for needle in [
        "ZEDIS_BRIDGE_BASE_PATH",
        "ZEDIS_BRIDGE_STORE",
        "ZEDIS_CONFIG_DIR",
        "zedis-web.healthPath",
        "zedis-web.readyPath",
        "/data/master.key",
        "subPath:",
        "readOnly: true",
        "persistentVolumeClaim:",
        "emptyDir:",
        "livenessProbe:",
        "readinessProbe:",
        "resources:",
    ] {
        assert!(deployment.contains(needle), "deployment.yaml missing `{needle}`");
    }

    let secret = read_repo_file("deploy/helm/zedis-web/templates/secret.yaml");
    assert!(
        secret.contains("ZEDIS_BRIDGE_STORE"),
        "secret.yaml missing ZEDIS_BRIDGE_STORE"
    );
    assert!(secret.contains("master.key"), "secret.yaml missing master.key");

    let pvc = read_repo_file("deploy/helm/zedis-web/templates/pvc.yaml");
    assert!(
        pvc.contains("PersistentVolumeClaim"),
        "pvc.yaml missing PersistentVolumeClaim"
    );
    assert!(
        pvc.contains(".Values.persistence.enabled"),
        "pvc.yaml must gate on persistence.enabled"
    );

    for rel in &required_files[2..] {
        let content = fs::read_to_string(root.join(rel)).expect("read Helm template");
        assert_eq!(
            content.matches("{{").count(),
            content.matches("}}").count(),
            "unbalanced Go template delimiters in {rel}"
        );
    }
}

#[test]
fn publish_workflow_configures_sbom_provenance_and_tag_gated_cosign() {
    let workflow = read_repo_file(".github/workflows/publish.yml");
    for needle in [
        "attestations: write",
        "id-token: write",
        "anchore/sbom-action",
        "spdx-json",
        "actions/attest-sbom",
        "actions/attest-build-provenance",
        "sigstore/cosign-installer",
        "cosign sign --yes",
        "startsWith(github.ref, 'refs/tags/') && github.event.repository.fork != true",
    ] {
        assert!(
            workflow.contains(needle),
            ".github/workflows/publish.yml missing `{needle}`"
        );
    }
}

#[test]
fn web_docs_document_deploy_packages_and_all_bridge_cli_flags() {
    let required_tokens = [
        "deploy/compose/docker-compose.yml",
        "deploy/systemd/zedis-bridge.service",
        "deploy/helm/zedis-web/",
        "scripts/web-offline-bundle.sh",
        "--listen",
        "--base-path",
        "ZEDIS_BRIDGE_BASE_PATH",
        "--static",
        "--insecure-cookie",
        "--store",
        "ZEDIS_BRIDGE_STORE",
        "--audit-log",
        "ZEDIS_BRIDGE_AUDIT_LOG",
        "--audit-writes",
        "ZEDIS_BRIDGE_AUDIT_WRITES",
        "--audit-retention-days",
        "ZEDIS_BRIDGE_AUDIT_RETENTION_DAYS",
        "--audit-webhook",
        "ZEDIS_BRIDGE_AUDIT_WEBHOOK",
        "--audit-webhook-format",
        "ZEDIS_BRIDGE_AUDIT_WEBHOOK_FORMAT",
        "--audit-webhook-secret",
        "ZEDIS_BRIDGE_AUDIT_WEBHOOK_SECRET",
        "--audit-webhook-events",
        "ZEDIS_BRIDGE_AUDIT_WEBHOOK_EVENTS",
        "--trusted-header",
        "ZEDIS_BRIDGE_TRUSTED_HEADER",
        "--trusted-proxy",
        "ZEDIS_BRIDGE_TRUSTED_PROXY",
        "--signup",
        "ZEDIS_BRIDGE_SIGNUP",
        "--users-file",
        "ZEDIS_BRIDGE_USERS_FILE",
        "ZEDIS_BRIDGE_SETUP_TOKEN",
        "ZEDIS_BRIDGE_USERS",
        "ZEDIS_CONFIG_DIR",
        "RUST_LOG",
        "RUST_ENV",
        "setup-token",
        "import-local",
        "--from",
        "--audit-file",
    ];

    for doc_path in ["docs/WEB.md", "docs/WEB_zh.md"] {
        let doc = read_repo_file(doc_path);
        for token in required_tokens {
            assert!(doc.contains(token), "{doc_path} missing `{token}`");
        }
    }
}

#[cfg(unix)]
fn sha256_verify_dir(dir: &Path) {
    use std::process::Command;

    let status = if Command::new("sha256sum").arg("--version").output().is_ok() {
        Command::new("sha256sum")
            .args(["-c", "SHA256SUMS"])
            .current_dir(dir)
            .status()
            .expect("run sha256sum -c")
    } else {
        Command::new("shasum")
            .args(["-a", "256", "-c", "SHA256SUMS"])
            .current_dir(dir)
            .status()
            .expect("run shasum -a 256 -c")
    };
    assert!(status.success(), "SHA256SUMS verification failed in {}", dir.display());
}

#[cfg(unix)]
#[test]
fn offline_bundle_script_help_manifest_only_and_skip_build() {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;

    let script = repo_root().join("scripts/web-offline-bundle.sh");
    let meta = fs::metadata(&script).expect("stat scripts/web-offline-bundle.sh");
    assert_ne!(
        meta.permissions().mode() & 0o111,
        0,
        "scripts/web-offline-bundle.sh must be executable"
    );

    let help = Command::new(&script).arg("--help").output().expect("run --help");
    assert!(help.status.success(), "--help must exit 0");
    let help_stdout = String::from_utf8_lossy(&help.stdout);
    for flag in [
        "--manifest-only",
        "--skip-build",
        "--binary-tar",
        "--image-tar",
        "--output-dir",
    ] {
        assert!(help_stdout.contains(flag), "--help missing {flag}");
    }

    let version = workspace_version();
    let scratch = tempfile::tempdir().expect("create scratch dir");
    let out_manifest = scratch.path().join("manifest-out");
    let manifest_run = Command::new(&script)
        .args(["--manifest-only", "--arch", "testarch", "--output-dir"])
        .arg(&out_manifest)
        .output()
        .expect("run --manifest-only");
    assert!(
        manifest_run.status.success(),
        "--manifest-only failed: {}",
        String::from_utf8_lossy(&manifest_run.stderr)
    );

    let bundle_name = format!("zedis-web-offline-{version}-testarch");
    let archive = out_manifest.join(format!("{bundle_name}.tar.gz"));
    let archive_sha = out_manifest.join(format!("{bundle_name}.tar.gz.sha256"));
    assert!(archive.is_file(), "expected archive {}", archive.display());
    assert!(archive_sha.is_file(), "expected sha256 file {}", archive_sha.display());

    let extract_manifest = scratch.path().join("extract-manifest");
    fs::create_dir_all(&extract_manifest).expect("mkdir extract-manifest");
    let untar = Command::new("tar")
        .args(["-xzf"])
        .arg(&archive)
        .arg("-C")
        .arg(&extract_manifest)
        .status()
        .expect("extract manifest-only archive");
    assert!(untar.success(), "tar extract failed");

    let bundle_root = extract_manifest.join(&bundle_name);
    for rel in [
        "deploy/compose/docker-compose.yml",
        "deploy/compose/.env.example",
        "deploy/systemd/zedis-bridge.service",
        "deploy/systemd/zedis-bridge.env.example",
        "deploy/helm/zedis-web/Chart.yaml",
        "INSTALL-OFFLINE.md",
        "SHA256SUMS",
    ] {
        assert!(bundle_root.join(rel).is_file(), "bundle missing {rel}");
    }
    assert!(!bundle_root.join("bin").exists(), "--manifest-only must omit bin/");
    sha256_verify_dir(&bundle_root);

    let fake_bin = scratch.path().join(format!("zedis-web-{version}-fake.tar.gz"));
    let fake_img = scratch.path().join(format!("zedis-web-image-{version}.tar"));
    fs::write(&fake_bin, b"binary-tar-fixture").expect("write fake bin tar");
    fs::write(&fake_img, b"image-tar-fixture").expect("write fake image tar");

    let out_skip = scratch.path().join("skip-out");
    let skip_run = Command::new(&script)
        .args(["--skip-build", "--arch", "testarch", "--binary-tar"])
        .arg(&fake_bin)
        .arg("--image-tar")
        .arg(&fake_img)
        .arg("--output-dir")
        .arg(&out_skip)
        .output()
        .expect("run --skip-build");
    assert!(
        skip_run.status.success(),
        "--skip-build failed: {}",
        String::from_utf8_lossy(&skip_run.stderr)
    );

    let extract_skip = scratch.path().join("extract-skip");
    fs::create_dir_all(&extract_skip).expect("mkdir extract-skip");
    let skip_archive = out_skip.join(format!("{bundle_name}.tar.gz"));
    let untar_skip = Command::new("tar")
        .args(["-xzf"])
        .arg(&skip_archive)
        .arg("-C")
        .arg(&extract_skip)
        .status()
        .expect("extract skip-build archive");
    assert!(untar_skip.success(), "tar extract skip-build failed");

    let skip_root = extract_skip.join(&bundle_name);
    assert!(
        skip_root.join(format!("bin/zedis-web-{version}-fake.tar.gz")).is_file(),
        "skip-build bundle missing staged binary tar"
    );
    assert!(
        skip_root
            .join(format!("images/zedis-web-image-{version}.tar"))
            .is_file(),
        "skip-build bundle missing staged image tar"
    );
    let install_doc = fs::read_to_string(skip_root.join("INSTALL-OFFLINE.md")).expect("read INSTALL-OFFLINE.md");
    assert!(install_doc.contains(&format!("zedis-web-{version}-fake.tar.gz")));
    assert!(install_doc.contains(&format!("zedis-web-image-{version}.tar")));
    sha256_verify_dir(&skip_root);
}
