use anyhow::{bail, ensure, Context, Result};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    io::{self, Read},
    path::{Path, PathBuf},
};

const MODEL: &str = "e5-small";
const MODEL_REVISION: &str = "614241f622f53c4eeff9890bdc4f31cfecc418b3";
const RUNTIME_VERSION: &str = "1.23.2";

type Artifact = (&'static str, &'static str);

const MODEL_FILES: &[Artifact] = &[
    (
        "config.json",
        "bbb7c1333fc4b3e27fbc9cd5d2070aabcc1d4dfb99917c3633e772f97545a6b6",
    ),
    (
        "model.onnx",
        "ca456c06b3a9505ddfd9131408916dd79290368331e7d76bb621f1cba6bc8665",
    ),
    (
        "special_tokens_map.json",
        "d05497f1da52c5e09554c0cd874037a083e1dc1b9cfd48034d1c717f1afc07a7",
    ),
    (
        "tokenizer.json",
        "0b44a9d7b51c3c62626640cda0e2c2f70fdacdc25bbbd68038369d14ebdf4c39",
    ),
    (
        "tokenizer_config.json",
        "a1d6bc8734a6f635dc158508bef000f8e2e5a759c7d92f984b2c86e5ff53425b",
    ),
];

struct Runtime {
    #[cfg(feature = "semantic")]
    wheel_url: &'static str,
    #[cfg(feature = "semantic")]
    wheel_hash: &'static str,
    files: &'static [Artifact],
}

fn runtime() -> Option<Runtime> {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => Some(Runtime {
            #[cfg(feature = "semantic")]
            wheel_url: "https://files.pythonhosted.org/packages/b6/ca/862b1e7a639460f0ca25fd5b6135fb42cf9deea86d398a92e44dfda2279d/onnxruntime-1.23.2-cp313-cp313t-manylinux_2_27_x86_64.manylinux_2_28_x86_64.whl",
            #[cfg(feature = "semantic")]
            wheel_hash: "e2b9233c4947907fd1818d0e581c049c41ccc39b2856cc942ff6d26317cee145",
            files: &[
                ("libonnxruntime.so.1.23.2", "718c3fb0785d5ea06061b92c32ce4ad35be1bd4c71ae6192efe06f1ab21f0f8a"),
                ("libonnxruntime_providers_shared.so", "086ec1d5388f64153d9c63470d126693db9a182c8ce236d3a1119068471b8a0d"),
            ],
        }),
        ("macos", "aarch64") => Some(Runtime {
            #[cfg(feature = "semantic")]
            wheel_url: "https://files.pythonhosted.org/packages/1b/9e/f748cd64161213adeef83d0cb16cb8ace1e62fa501033acdd9f9341fff57/onnxruntime-1.23.2-cp312-cp312-macosx_13_0_arm64.whl",
            #[cfg(feature = "semantic")]
            wheel_hash: "b8f029a6b98d3cf5be564d52802bb50a8489ab73409fa9db0bf583eabb7c2321",
            files: &[
                ("libonnxruntime.1.23.2.dylib", "92500010659b052368797e30c1841956b0efd699a8061ef8b3b25f27449c86e7"),
            ],
        }),
        _ => None,
    }
}

#[derive(Serialize)]
pub(crate) struct ModelStatus {
    model: &'static str,
    model_revision: &'static str,
    runtime_version: &'static str,
    platform: String,
    feature_enabled: bool,
    supported_platform: bool,
    pub(crate) installed: bool,
    pub(crate) path: PathBuf,
    pub(crate) runtime_path: Option<PathBuf>,
    invalid_files: Vec<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    probe: Option<serde_json::Value>,
}

fn default_path() -> Result<PathBuf> {
    let data_home = match env::var_os("XDG_DATA_HOME").filter(|value| !value.is_empty()) {
        Some(value) => PathBuf::from(value),
        None => PathBuf::from(
            env::var_os("HOME")
                .or_else(|| env::var_os("USERPROFILE"))
                .filter(|value| !value.is_empty())
                .context("set XDG_DATA_HOME or HOME to locate the E5 installation")?,
        )
        .join(".local/share"),
    };
    ensure!(
        data_home.is_absolute(),
        "model data directory must be absolute"
    );
    Ok(data_home.join("agent-memory/models").join(MODEL))
}

fn file_matches(path: &Path, expected_hash: &str) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
    };
    if !metadata.is_file() {
        return Ok(false);
    }
    let mut file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut hash = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let size = file.read(&mut buffer)?;
        if size == 0 {
            break;
        }
        hash.update(&buffer[..size]);
    }
    Ok(format!("{:x}", hash.finalize()) == expected_hash)
}

pub(crate) fn status() -> Result<ModelStatus> {
    status_at(default_path()?)
}

fn status_at(path: PathBuf) -> Result<ModelStatus> {
    let runtime = runtime();
    let runtime_path = runtime
        .as_ref()
        .map(|runtime| path.join(runtime.files[0].0));
    let mut invalid_files = Vec::new();
    let regular_directory = match fs::symlink_metadata(&path) {
        Ok(metadata) => metadata.is_dir(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
    };
    for &(name, expected_hash) in MODEL_FILES.iter().chain(
        runtime
            .as_ref()
            .into_iter()
            .flat_map(|runtime| runtime.files),
    ) {
        if !regular_directory || !file_matches(&path.join(name), expected_hash)? {
            invalid_files.push(name);
        }
    }
    Ok(ModelStatus {
        model: MODEL,
        model_revision: MODEL_REVISION,
        runtime_version: RUNTIME_VERSION,
        platform: format!("{}-{}", env::consts::OS, env::consts::ARCH),
        feature_enabled: cfg!(feature = "semantic"),
        supported_platform: runtime.is_some(),
        installed: runtime.is_some() && invalid_files.is_empty(),
        path,
        runtime_path,
        invalid_files,
        probe: None,
    })
}

pub(crate) fn status_with_probe() -> Result<ModelStatus> {
    let mut status = status()?;
    let probe = if status.installed {
        crate::semantic::SemanticProvider::load(None).and_then(|model| model.probe())
    } else {
        Err(anyhow::anyhow!(
            "verified local E5 installation unavailable"
        ))
    };
    status.probe = Some(match probe {
        Ok(dimensions) => serde_json::json!({"ok": true, "dimensions": dimensions}),
        Err(error) => serde_json::json!({"ok": false, "error": format!("{error:#}")}),
    });
    Ok(status)
}

#[cfg(feature = "semantic")]
pub(crate) fn installed_runtime() -> Result<PathBuf> {
    let runtime = runtime().context("set ORT_DYLIB_PATH to the absolute path of ONNX Runtime")?;
    let path = default_path()?;
    for &(name, hash) in runtime.files {
        ensure!(
            file_matches(&path.join(name), hash)?,
            "local ONNX Runtime is unavailable; run `agent-memory model install e5-small` or set ORT_DYLIB_PATH",
        );
    }
    Ok(path.join(runtime.files[0].0))
}

#[cfg(feature = "semantic")]
pub(crate) fn require_installed() -> Result<ModelStatus> {
    let status = status()?;
    ensure!(
        status.installed,
        "local E5 model is unavailable at {}; run `agent-memory model install e5-small` or configure --model-dir / --semantic-model-dir and ORT_DYLIB_PATH",
        status.path.display()
    );
    Ok(status)
}

#[cfg(not(feature = "semantic"))]
pub(crate) fn install() -> Result<ModelStatus> {
    bail!("model install requires a binary built with --features semantic")
}

#[cfg(feature = "semantic")]
pub(crate) fn install() -> Result<ModelStatus> {
    let runtime = runtime()
        .context("automatic model installation is supported on Linux x86-64 and macOS Arm64")?;
    let current = status()?;
    if current.installed {
        return Ok(current);
    }
    let path = current.path;
    match fs::symlink_metadata(&path) {
        Ok(_) => bail!(
            "installation target {} already exists with invalid or missing files; move it aside and rerun model install",
            path.display()
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let parent = path.parent().context("installation path has no parent")?;
    fs::create_dir_all(parent)?;
    let stage = tempfile::Builder::new()
        .prefix(".e5-small-")
        .tempdir_in(parent)?;
    eprintln!("Downloading approximately 505 MB for e5-small and ONNX Runtime");
    let model_base = format!(
        "https://huggingface.co/intfloat/multilingual-e5-small/resolve/{MODEL_REVISION}/onnx"
    );
    for &(name, hash) in MODEL_FILES {
        download(
            &format!("{model_base}/{name}"),
            &stage.path().join(name),
            hash,
        )?;
    }
    let wheel = stage.path().join("onnxruntime.whl");
    download(runtime.wheel_url, &wheel, runtime.wheel_hash)?;
    {
        let file = fs::File::open(&wheel)?;
        let mut archive = zip::ZipArchive::new(file).context("read ONNX Runtime wheel")?;
        for &(name, hash) in runtime.files {
            let entry_name = format!("onnxruntime/capi/{name}");
            let mut entry = archive
                .by_name(&entry_name)
                .with_context(|| format!("read wheel entry {entry_name}"))?;
            let path = stage.path().join(name);
            let mut output = fs::File::create_new(&path)?;
            io::copy(&mut entry, &mut output)?;
            output.sync_all()?;
            ensure!(file_matches(&path, hash)?, "SHA-256 mismatch for {name}");
        }
    }
    fs::remove_file(&wheel)?;
    match fs::rename(stage.path(), &path) {
        Ok(()) => status_at(path),
        Err(error) => {
            let current = status_at(path)?;
            if current.installed {
                return Ok(current);
            }
            Err(error).context("publish verified model installation")
        }
    }
}

#[cfg(feature = "semantic")]
fn download(url: &str, path: &Path, expected_hash: &str) -> Result<()> {
    eprintln!(
        "Downloading {}",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    let status = std::process::Command::new("curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--connect-timeout",
            "15",
            "--max-time",
            "600",
            "--max-filesize",
            "600000000",
            "--retry",
            "2",
            "--output",
        ])
        .arg(path)
        .arg(url)
        .status()
        .context("model installation requires curl")?;
    ensure!(status.success(), "download failed for {url}");
    ensure!(
        file_matches(path, expected_hash)?,
        "SHA-256 mismatch for {}",
        path.display()
    );
    fs::File::open(path)?.sync_all()?;
    Ok(())
}
