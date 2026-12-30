//! 壳工程生成器：读 ohos-app.toml、模板、应用资源与构建产物，写出一份 HAP 工程。

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};

use serde::Deserialize;
use serde_json::json;

/// 清单文件名。
const MANIFEST: &str = ".gpui-ohos-shell.json";

/// cdylib 在 install 时把同目录的这个名字写进 LD_PRELOAD（gpui_ohos 的 napi/shim.rs）。
const SHIM_NAME: &str = "liburing_shim.so";

/// 生成器写过的文件清单。
#[derive(Deserialize, serde::Serialize)]
struct ShellManifest {
    files: Vec<String>,
}

/// 应用元数据。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Metadata {
    pub app: AppMeta,
    #[serde(default)]
    pub signing: SigningMeta,
    #[serde(default)]
    pub permissions: BTreeMap<String, String>,
    #[serde(default)]
    pub binaries: Vec<BinaryMeta>,
    #[serde(default)]
    pub open_with: OpenWithMeta,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppMeta {
    pub name: String,
    pub bundle_name: String,
    pub vendor: String,
    pub version_name: String,
    pub version_code: i64,
    pub device_types: Vec<String>,
    pub cdylib: String,
    #[serde(default)]
    pub raw_files: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SigningMeta {
    pub config: Option<String>,
    pub signer: Option<String>,
    #[serde(default)]
    pub configs: BTreeMap<String, SigningConfig>,
}

#[derive(Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct SigningConfig {
    pub store_file: String,
    pub store_password: String,
    pub cert_path: String,
    pub key_alias: String,
    pub key_password: String,
    pub profile: String,
    #[serde(default = "default_sign_alg")]
    pub sign_alg: String,
}

fn default_sign_alg() -> String {
    "SHA256withECDSA".to_string()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BinaryMeta {
    pub path: String,
    pub source: String,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct OpenWithMeta {
    #[serde(default)]
    pub types: Vec<String>,
}

/// 一次生成的输入。
pub struct Options {
    pub metadata: PathBuf,
    pub out: PathBuf,
    pub signing: Option<String>,
    pub commit_sha: Option<String>,
    pub cdylib: Option<PathBuf>,
    pub shim: Option<PathBuf>,
    pub resources: Option<PathBuf>,
    pub binaries: Option<PathBuf>,
    pub template: Option<PathBuf>,
}

/// 生成结果的失败说明。
pub type Failure = String;

fn walk(root: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) -> Result<(), Failure> {
    let mut entries: Vec<PathBuf> = fs::read_dir(root)
        .map_err(|error| format!("cannot read {}: {error}", root.display()))?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| format!("cannot read {}: {error}", root.display()))?;
    entries.sort();
    for path in entries {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .ok_or_else(|| format!("{} has no file name", path.display()))?;
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if path.is_dir() {
            walk(&path, &rel, out)?;
        } else {
            out.push((rel, path));
        }
    }
    Ok(())
}

fn is_text(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|extension| extension.to_str()),
        Some("ets" | "ts" | "json5" | "json" | "txt" | "tsx")
    )
}

fn substitute(text: &str, cdylib: &str, device_types: &[String]) -> Result<String, Failure> {
    let device_types = serde_json::to_string(device_types)
        .map_err(|error| format!("device_types cannot be written: {error}"))?;
    Ok(text
        .replace("{{cdylib}}", cdylib)
        .replace("{{device_types}}", &device_types))
}

/// 相对路径按 base 解析；base 是 ohos-app.toml 所在目录或二进制目录。
/// 写进工程的路径要能直接使用，所以同时去掉 `.` 与 `..` 段。
fn resolve(base: &Path, path: &Path) -> String {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    };
    let mut normalized = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str())
            }
        }
    }
    normalized.to_string_lossy().into_owned()
}

/// 序列化成带结尾换行的文本。
fn pretty(value: &serde_json::Value, what: &str) -> Result<String, Failure> {
    serde_json::to_string_pretty(value)
        .map(|text| format!("{text}\n"))
        .map_err(|error| format!("{what} cannot be written: {error}"))
}

/// 两个路径是不是同一个文件：写法可能不同（相对路径、带 `..`）。
fn same_file(left: &Path, right: &Path) -> Result<bool, Failure> {
    let left = fs::canonicalize(left)
        .map_err(|error| format!("cannot resolve {}: {error}", left.display()))?;
    let right = fs::canonicalize(right)
        .map_err(|error| format!("cannot resolve {}: {error}", right.display()))?;
    Ok(left == right)
}

/// 一份输出文件的内容。
enum Content {
    /// 从磁盘原样复制。
    Copy(PathBuf),
    /// 生成的文本。
    Text(String),
}

struct Output {
    rel: String,
    content: Content,
}

/// 一次生成的全部输出：路径冲突与可读性在写出任何文件之前查完。
#[derive(Default)]
struct Plan {
    outputs: Vec<Output>,
    origins: BTreeMap<String, String>,
}

impl Plan {
    fn add(&mut self, rel: &str, origin: &str, content: Content) -> Result<(), Failure> {
        if let Content::Copy(source) = &content {
            // 复制源的读取在写出任何文件之前确认，失败时工程不会只写了一半。
            fs::File::open(source)
                .map_err(|error| format!("cannot read {}: {error}", source.display()))?;
        }
        if let Some(existing) = self.origins.get(rel) {
            return Err(format!("{rel} is written by both {existing} and {origin}"));
        }
        self.origins.insert(rel.to_string(), origin.to_string());
        self.outputs.push(Output {
            rel: rel.to_string(),
            content,
        });
        Ok(())
    }

    /// 已经计划过的同名输出。
    fn planned(&self, rel: &str) -> Option<&Content> {
        self.outputs
            .iter()
            .find(|output| output.rel == rel)
            .map(|output| &output.content)
    }
}

struct Writer {
    out: PathBuf,
    written: Vec<String>,
    /// 这次新建的目录，回滚时删掉，免得 out 留下空目录挡住下一次生成。
    created_dirs: Vec<PathBuf>,
}

impl Writer {
    fn new(out: PathBuf) -> Self {
        Self {
            out,
            written: Vec::new(),
            created_dirs: Vec::new(),
        }
    }

    fn write(&mut self, output: &Output) -> Result<(), Failure> {
        let path = self.out.join(&output.rel);
        self.create_parents(&path)?;
        match &output.content {
            Content::Text(text) => {
                fs::write(&path, text.as_bytes())
                    .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
            }
            Content::Copy(source) => {
                let bytes = fs::read(source)
                    .map_err(|error| format!("cannot read {}: {error}", source.display()))?;
                fs::write(&path, &bytes)
                    .map_err(|error| format!("cannot write {}: {error}", path.display()))?;
                // 随包二进制与库的权限位（执行位）跟着源文件走。
                let permissions = fs::metadata(source)
                    .map_err(|error| format!("cannot read {}: {error}", source.display()))?
                    .permissions();
                fs::set_permissions(&path, permissions).map_err(|error| {
                    format!("cannot set the mode of {}: {error}", path.display())
                })?;
            }
        }
        self.written.push(output.rel.clone());
        Ok(())
    }

    fn create_parents(&mut self, path: &Path) -> Result<(), Failure> {
        let parent = path
            .parent()
            .ok_or_else(|| format!("{} has no parent directory", path.display()))?;
        let mut missing = Vec::new();
        let mut cursor = parent;
        while cursor != self.out.as_path() && !cursor.exists() {
            missing.push(cursor.to_path_buf());
            cursor = cursor
                .parent()
                .ok_or_else(|| format!("{} is outside {}", parent.display(), self.out.display()))?;
        }
        fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create {}: {error}", parent.display()))?;
        self.created_dirs.extend(missing);
        Ok(())
    }

    /// 删掉这次写出的文件与新建的目录。
    fn rollback(&self) -> Result<(), Failure> {
        for rel in self.written.iter().rev() {
            let path = self.out.join(rel);
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("cannot remove {}: {error}", path.display())),
            }
        }
        // 先删深的目录，父目录才空得下来。
        let mut dirs = self.created_dirs.clone();
        dirs.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
        for dir in &dirs {
            match fs::remove_dir(dir) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(format!("cannot remove {}: {error}", dir.display())),
            }
        }
        Ok(())
    }
}

/// 写出全部输出与清单；任何一步失败都删掉这次写出的文件。
fn write_all(
    out: &Path,
    plan: &Plan,
    manifest_path: &Path,
    previous: &[String],
) -> Result<(), Failure> {
    let mut writer = Writer::new(out.to_path_buf());
    let result = (|| -> Result<(), Failure> {
        for output in &plan.outputs {
            writer.write(output)?;
        }
        let mut written = writer.written.clone();
        written.sort();
        // 清单里这一次没有产出的文件删掉。删在写清单之前：删失败时清单还是上一份，
        // 下一次生成照样会去清这些残留。
        for old in previous {
            if written.iter().any(|rel| rel == old) {
                continue;
            }
            let path = out.join(old);
            if path.is_file() {
                fs::remove_file(&path)
                    .map_err(|error| format!("cannot remove {}: {error}", path.display()))?;
            }
        }
        let manifest = ShellManifest { files: written };
        let manifest_text = serde_json::to_string_pretty(&manifest)
            .map_err(|error| format!("manifest cannot be written: {error}"))?;
        fs::write(manifest_path, format!("{manifest_text}\n"))
            .map_err(|error| format!("cannot write {}: {error}", manifest_path.display()))?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(()),
        Err(error) => match writer.rollback() {
            Ok(()) => Err(error),
            Err(cleanup) => Err(format!(
                "{error}; rolling the written files back failed: {cleanup}"
            )),
        },
    }
}

fn validate(metadata: &Metadata, options: &Options, signing: &Signing) -> Result<(), Failure> {
    let app = &metadata.app;
    for (name, value) in [
        ("app.name", &app.name),
        ("app.bundle_name", &app.bundle_name),
        ("app.vendor", &app.vendor),
        ("app.version_name", &app.version_name),
        ("app.cdylib", &app.cdylib),
    ] {
        if value.trim().is_empty() {
            return Err(format!("[app] {name} is required"));
        }
    }
    if app.version_code < 1 || app.version_code > 2_147_483_647 {
        return Err(format!(
            "[app] version_code {} is outside 1..=2147483647",
            app.version_code
        ));
    }
    if app.device_types.is_empty() {
        return Err("[app] device_types is required".to_string());
    }
    if !valid_bundle_name(&app.bundle_name) {
        return Err(format!(
            "[app] bundle_name {} does not match the bundle name rule",
            app.bundle_name
        ));
    }
    if !valid_cdylib(&app.cdylib) {
        return Err(format!(
            "[app] cdylib {} does not match ^[a-z][a-z0-9_]*$",
            app.cdylib
        ));
    }
    for (field, path) in [
        ("store_file", &signing.config.store_file),
        ("cert_path", &signing.config.cert_path),
        ("profile", &signing.config.profile),
    ] {
        check_file(
            Path::new(path),
            &format!("signing config {}: {field}", signing.name),
        )?;
    }
    let signer_path = Path::new(signing.signer);
    check_file(signer_path, "[signing] signer")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(signer_path)
            .map_err(|error| format!("cannot read {}: {error}", signing.signer))?
            .permissions()
            .mode();
        if mode & 0o111 == 0 {
            return Err(format!(
                "[signing] signer {} is not executable",
                signing.signer
            ));
        }
    }
    if let Some(sha) = &options.commit_sha {
        if sha.len() != 40 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(format!("--commit-sha {sha} is not 40 hexadecimal digits"));
        }
    }
    let cdylib_file = format!("lib{}.so", app.cdylib);
    if let Some(cdylib) = &options.cdylib {
        check_file(cdylib, "--cdylib")?;
        check_file_name(cdylib, &cdylib_file, "--cdylib")?;
    }
    if let Some(shim) = &options.shim {
        check_file(shim, "--shim")?;
        check_file_name(shim, SHIM_NAME, "--shim")?;
    }
    for binary in &metadata.binaries {
        check_file(Path::new(&binary.source), "binary source")?;
        if !binary.path.starts_with("libs/") {
            return Err(format!("binary path {} must start with libs/", binary.path));
        }
        // 声明的路径写进 module.json5，也决定文件在 entry/ 下的位置，`..` 段会写到生成目录之外。
        if Path::new(&binary.path).components().any(|component| {
            matches!(
                component,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        }) {
            return Err(format!(
                "binary path {} must hold no .. or absolute segment",
                binary.path
            ));
        }
    }
    Ok(())
}

/// 选中的签名：配置名、配置与签名器。命令行 `--signing` 优先，其次 `[signing].config`。
struct Signing<'a> {
    name: &'a str,
    config: &'a SigningConfig,
    signer: &'a str,
}

fn selected_signing<'a>(
    metadata: &'a Metadata,
    options: &'a Options,
) -> Result<Signing<'a>, Failure> {
    let name = options
        .signing
        .as_deref()
        .or(metadata.signing.config.as_deref())
        .ok_or("[signing] config is required, or pass --signing NAME")?;
    let config = metadata
        .signing
        .configs
        .get(name)
        .ok_or_else(|| format!("[signing.configs] has no entry {name}"))?;
    let signer = metadata
        .signing
        .signer
        .as_deref()
        .ok_or("[signing] signer is required")?;
    Ok(Signing {
        name,
        config,
        signer,
    })
}

/// 校验一份输入文件存在且是普通文件。
fn check_file(path: &Path, what: &str) -> Result<(), Failure> {
    if !path.exists() {
        return Err(format!("{what} {} does not exist", path.display()));
    }
    if !path.is_file() {
        return Err(format!("{what} {} is not a file", path.display()));
    }
    Ok(())
}

/// 校验一份输入文件的名字：模板与运行时按固定的名字找它。
fn check_file_name(path: &Path, expected: &str, what: &str) -> Result<(), Failure> {
    let name = path
        .file_name()
        .ok_or_else(|| format!("{what} {} has no file name", path.display()))?;
    if name != OsStr::new(expected) {
        return Err(format!(
            "{what} {} must be named {expected}",
            path.display()
        ));
    }
    Ok(())
}

fn valid_bundle_name(name: &str) -> bool {
    let parts: Vec<&str> = name.split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    parts.iter().all(|part| {
        let mut chars = part.chars();
        match chars.next() {
            Some(first) if first.is_ascii_alphabetic() => {
                chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
            }
            Some(_) | None => false,
        }
    })
}

fn valid_cdylib(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {
            chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        }
        Some(_) | None => false,
    }
}

fn permissions_exist(metadata: &Metadata, resources: &Path) -> Result<(), Failure> {
    if metadata.permissions.is_empty() {
        return Ok(());
    }
    let file = resources.join("entry/src/main/resources/base/element/string.json");
    let text = fs::read_to_string(&file)
        .map_err(|error| format!("cannot read {}: {error}", file.display()))?;
    let document: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| format!("{} is not JSON: {error}", file.display()))?;
    let rows = document
        .get("string")
        .and_then(|value| value.as_array())
        .ok_or_else(|| format!("{} has no string array", file.display()))?;
    let mut keys = Vec::new();
    for row in rows {
        let name = row
            .get("name")
            .and_then(|name| name.as_str())
            .ok_or_else(|| format!("{} has a string entry without a name", file.display()))?;
        keys.push(name.to_string());
    }
    for reason in metadata.permissions.values() {
        if !keys.iter().any(|key| key == reason) {
            return Err(format!(
                "permission reason {reason} is not in {}",
                file.display()
            ));
        }
    }
    Ok(())
}

/// 上一次的清单：out 非空却没有清单时拒绝写入，避免覆盖不是本生成器产出的目录。
fn previous_files(out: &Path, manifest_path: &Path) -> Result<Vec<String>, Failure> {
    if !out.exists() {
        return Ok(Vec::new());
    }
    let non_empty = fs::read_dir(out)
        .map_err(|error| format!("cannot read {}: {error}", out.display()))?
        .next()
        .is_some();
    if !non_empty {
        return Ok(Vec::new());
    }
    if !manifest_path.exists() {
        return Err(format!(
            "{} is not empty and has no {MANIFEST}; refusing to write",
            out.display()
        ));
    }
    let text = fs::read_to_string(manifest_path)
        .map_err(|error| format!("cannot read {}: {error}", manifest_path.display()))?;
    let manifest: ShellManifest = serde_json::from_str(&text)
        .map_err(|error| format!("{} is not valid: {error}", manifest_path.display()))?;
    Ok(manifest.files)
}

/// 生成一份 HAP 工程。
pub fn generate(options: &Options) -> Result<(), Failure> {
    let metadata_path = fs::canonicalize(&options.metadata)
        .map_err(|error| format!("cannot resolve {}: {error}", options.metadata.display()))?;
    let metadata_text = fs::read_to_string(&metadata_path)
        .map_err(|error| format!("cannot read {}: {error}", metadata_path.display()))?;
    let mut metadata: Metadata = toml::from_str(&metadata_text)
        .map_err(|error| format!("{} is not valid: {error}", options.metadata.display()))?;
    let app_dir = metadata_path
        .parent()
        .ok_or_else(|| format!("{} has no directory", metadata_path.display()))?
        .to_path_buf();
    // 元数据里的相对路径按 ohos-app.toml 所在目录解析：生成的工程在别处，写进工程的路径必须是绝对的。
    metadata.signing.signer = metadata
        .signing
        .signer
        .as_deref()
        .map(|path| resolve(&app_dir, Path::new(path)));
    for config in metadata.signing.configs.values_mut() {
        config.store_file = resolve(&app_dir, Path::new(&config.store_file));
        config.cert_path = resolve(&app_dir, Path::new(&config.cert_path));
        config.profile = resolve(&app_dir, Path::new(&config.profile));
    }
    let resources = options
        .resources
        .clone()
        .unwrap_or_else(|| app_dir.join("ohos/resources"));
    let binaries = options
        .binaries
        .clone()
        .unwrap_or_else(|| app_dir.join("ohos/binaries"));
    for binary in &mut metadata.binaries {
        binary.source = resolve(&binaries, Path::new(&binary.source));
    }
    let signing = selected_signing(&metadata, options)?;
    validate(&metadata, options, &signing)?;
    let template = options
        .template
        .clone()
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("template"));
    if !template.is_dir() {
        return Err(format!(
            "template {} is not a directory",
            template.display()
        ));
    }
    // 应用资源与随包二进制目录的路径写错会产出缺资源或缺随包库的工程，在写出任何文件之前报出来。
    if !resources.is_dir() {
        return Err(format!(
            "resources {} is not a directory",
            resources.display()
        ));
    }
    if !binaries.is_dir() && (binaries.exists() || !metadata.binaries.is_empty()) {
        return Err(format!(
            "binaries {} is not a directory",
            binaries.display()
        ));
    }
    permissions_exist(&metadata, &resources)?;

    let out = if options.out.is_absolute() {
        options.out.clone()
    } else {
        std::env::current_dir()
            .map_err(|error| format!("cannot read the working directory: {error}"))?
            .join(&options.out)
    };
    let manifest_path = out.join(MANIFEST);
    let previous = previous_files(&out, &manifest_path)?;

    let cdylib_name = metadata.app.cdylib.clone();
    let cdylib_file = format!("lib{cdylib_name}.so");
    let mut plan = Plan::default();

    // 模板：路径与文本里的 {{cdylib}} 一起换掉。
    let mut template_files = Vec::new();
    walk(&template, "", &mut template_files)?;
    for (rel, path) in &template_files {
        let rel = rel.replace("{{cdylib}}", &cdylib_name);
        if is_text(path) {
            let text = fs::read_to_string(path)
                .map_err(|error| format!("cannot read {}: {error}", path.display()))?;
            let text = substitute(&text, &cdylib_name, &metadata.app.device_types)?;
            if text.contains("{{") {
                return Err(format!("{rel} still holds a template placeholder"));
            }
            plan.add(&rel, "the template", Content::Text(text))?;
        } else {
            plan.add(&rel, "the template", Content::Copy(path.clone()))?;
        }
    }

    // 应用资源：与模板或生成物同路径就是冲突。
    let mut app_files = Vec::new();
    walk(&resources, "", &mut app_files)?;
    for (rel, path) in &app_files {
        plan.add(rel, "the app resources", Content::Copy(path.clone()))?;
    }

    // 构建产物：cdylib、shim 与随包二进制都进 entry/libs/。
    if let Some(cdylib) = &options.cdylib {
        plan.add(
            &format!("entry/libs/arm64-v8a/{cdylib_file}"),
            "the cdylib",
            Content::Copy(cdylib.clone()),
        )?;
    }
    if let Some(shim) = &options.shim {
        plan.add(
            &format!("entry/libs/arm64-v8a/{SHIM_NAME}"),
            "the shim",
            Content::Copy(shim.clone()),
        )?;
    }
    for binary in &metadata.binaries {
        // module.json5 的 executableBinaryPaths 写的就是这个路径，文件放在 entry/{path}。
        let source = PathBuf::from(&binary.source);
        if let Ok(rel) = source.strip_prefix(&binaries) {
            // 二进制目录下的文件按相对路径整体进 entry/libs/，声明的 path 要与它一致。
            let expected = format!("libs/{}", rel.to_string_lossy());
            if binary.path != expected {
                return Err(format!(
                    "binary {} is declared at {} but its source under {} lands at {}",
                    binary.source,
                    binary.path,
                    binaries.display(),
                    expected
                ));
            }
        }
        plan.add(
            &format!("entry/{}", binary.path),
            "the binaries",
            Content::Copy(source),
        )?;
    }
    // 随包库：二进制目录下的每个文件都进 entry/libs/，[[binaries]] 声明的那个就是同一份文件。
    let mut bundled_files = Vec::new();
    if binaries.is_dir() {
        walk(&binaries, "", &mut bundled_files)?;
    }
    for (rel, path) in &bundled_files {
        let target = format!("entry/libs/{rel}");
        match plan.planned(&target) {
            Some(Content::Copy(source)) => {
                if !same_file(source, path)? {
                    return Err(format!(
                        "{target} is written by both the binaries and {}",
                        binaries.display()
                    ));
                }
            }
            Some(Content::Text(_)) => {
                return Err(format!(
                    "{target} is written by both the generator and {}",
                    binaries.display()
                ));
            }
            None => {
                plan.add(&target, "the binaries", Content::Copy(path.clone()))?;
            }
        }
    }
    if let Some(sha) = &options.commit_sha {
        plan.add(
            "entry/src/main/resources/rawfile/commit-sha.txt",
            "the commit sha",
            Content::Text(format!("{sha}\n")),
        )?;
    }
    // raw_files 是应用自己按名字去 rawfile 里读的文件，生成器确认每个名字都有产出。
    for name in &metadata.app.raw_files {
        let rel = format!("entry/src/main/resources/rawfile/{name}");
        if !plan.origins.contains_key(&rel) {
            return Err(format!(
                "raw_files lists {name}, but nothing produces {rel}"
            ));
        }
    }

    // AppScope/app.json5。
    let app_json = json!({
        "app": {
            "bundleName": metadata.app.bundle_name,
            "vendor": metadata.app.vendor,
            "versionCode": metadata.app.version_code,
            "versionName": metadata.app.version_name,
            "icon": "$media:layered_image",
            "label": "$string:app_name"
        }
    });
    plan.add(
        "AppScope/app.json5",
        "the generator",
        Content::Text(pretty(&app_json, "AppScope/app.json5")?),
    )?;

    // entry/src/main/module.json5。
    let permissions: Vec<serde_json::Value> = metadata
        .permissions
        .iter()
        .map(|(name, reason)| {
            json!({
                "name": name,
                "reason": format!("$string:{reason}"),
                "usedScene": {
                    "abilities": ["EntryAbility"],
                    "when": "inuse"
                }
            })
        })
        .collect();
    let mut skills = vec![json!({
        "entities": ["entity.system.home"],
        "actions": ["ohos.want.action.home"]
    })];
    if !metadata.open_with.types.is_empty() {
        let uris: Vec<serde_json::Value> = metadata
            .open_with
            .types
            .iter()
            .map(|kind| json!({"scheme": "file", "type": kind, "linkFeature": "FileOpen"}))
            .collect();
        skills.push(json!({
            "actions": ["ohos.want.action.viewData"],
            "uris": uris
        }));
    }
    let mut module = json!({
        "name": "entry",
        "type": "entry",
        "description": "$string:module_desc",
        "mainElement": "EntryAbility",
        "deviceTypes": metadata.app.device_types,
        "deliveryWithInstall": true,
        "installationFree": false,
        "pages": "$profile:main_pages",
        "metadata": [{
            "name": "ohos.fileshare.supportPreservePersistentPermission",
            "value": "true"
        }],
        "abilities": [{
            "name": "EntryAbility",
            "srcEntry": "./ets/qability/QAbility.ets",
            "description": "$string:EntryAbility_desc",
            "icon": "$media:layered_image",
            "label": "$string:EntryAbility_label",
            "startWindowIcon": "$media:startIcon",
            "startWindowBackground": "$color:start_window_background",
            "exported": true,
            "launchType": "multiton",
            "supportWindowMode": ["fullscreen", "floating"],
            "skills": skills
        }]
    });
    if !permissions.is_empty() {
        module["requestPermissions"] = json!(permissions);
    }
    if !metadata.binaries.is_empty() {
        let rows: Vec<serde_json::Value> = metadata
            .binaries
            .iter()
            .map(|binary| json!({"path": binary.path}))
            .collect();
        module["executableBinaryPaths"] = json!(rows);
    }
    let module_json = json!({"module": module});
    plan.add(
        "entry/src/main/module.json5",
        "the generator",
        Content::Text(pretty(&module_json, "entry/src/main/module.json5")?),
    )?;

    // build-profile.json5：选中的签名配置写进 products。
    let signing_configs: Vec<serde_json::Value> = metadata
        .signing
        .configs
        .iter()
        .map(|(name, config)| {
            json!({
                "name": name,
                "material": {
                    "storePassword": config.store_password,
                    "certpath": config.cert_path,
                    "keyAlias": config.key_alias,
                    "keyPassword": config.key_password,
                    "profile": config.profile,
                    "signAlg": config.sign_alg,
                    "storeFile": config.store_file
                },
                "type": "HarmonyOS"
            })
        })
        .collect();
    let mut product = json!({
        "name": "default",
        "targetSdkVersion": "26.0.0",
        "compatibleSdkVersion": "26.0.0",
        "runtimeOS": "HarmonyOS",
        "buildOption": {
            "strictMode": {
                "caseSensitiveCheck": true,
                "useNormalizedOHMUrl": true
            }
        }
    });
    product["signingConfig"] = json!(signing.name);
    let profile = json!({
        "app": {
            "signingConfigs": signing_configs,
            "products": [product],
            "buildModeSet": [{"name": "debug"}, {"name": "release"}]
        },
        "modules": [{
            "name": "entry",
            "srcPath": "./entry",
            "targets": [{"name": "default", "applyToProducts": ["default"]}]
        }]
    });
    plan.add(
        "build-profile.json5",
        "the generator",
        Content::Text(pretty(&profile, "build-profile.json5")?),
    )?;

    // 根 oh-package.json5。
    let root_package = json!({
        "modelVersion": "26.0.0",
        "description": format!("The HarmonyOS shell of {}", metadata.app.name),
        "dependencies": {}
    });
    plan.add(
        "oh-package.json5",
        "the generator",
        Content::Text(pretty(&root_package, "oh-package.json5")?),
    )?;

    // 重签任务要的那份配置。
    let signing_json = json!({
        "signer": signing.signer,
        "materialScript": Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tools/signing-material.mjs")
            .to_string_lossy(),
        "materialDir": out.join(".signing-material").to_string_lossy()
    });
    plan.add(
        "ohos-signing.json",
        "the generator",
        Content::Text(pretty(&signing_json, "ohos-signing.json")?),
    )?;

    fs::create_dir_all(&out)
        .map_err(|error| format!("cannot create {}: {error}", out.display()))?;
    write_all(&out, &plan, &manifest_path, &previous)
}

/// 命令行入口。
pub fn run(args: &[String]) -> i32 {
    let mut metadata = None;
    let mut out = None;
    let mut options = Options {
        metadata: PathBuf::new(),
        out: PathBuf::new(),
        signing: None,
        commit_sha: None,
        cdylib: None,
        shim: None,
        resources: None,
        binaries: None,
        template: None,
    };
    let mut index = 0;
    while index < args.len() {
        let flag = args[index].as_str();
        let mut value = || -> Result<String, Failure> {
            index += 1;
            args.get(index)
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        let result: Result<(), Failure> = (|| {
            match flag {
                "generate" => {}
                "--metadata" => metadata = Some(PathBuf::from(value()?)),
                "--out" => out = Some(PathBuf::from(value()?)),
                "--signing" => options.signing = Some(value()?),
                "--commit-sha" => options.commit_sha = Some(value()?),
                "--cdylib" => options.cdylib = Some(PathBuf::from(value()?)),
                "--shim" => options.shim = Some(PathBuf::from(value()?)),
                "--resources" => options.resources = Some(PathBuf::from(value()?)),
                "--binaries" => options.binaries = Some(PathBuf::from(value()?)),
                "--template" => options.template = Some(PathBuf::from(value()?)),
                other => return Err(format!("unknown argument {other}")),
            }
            Ok(())
        })();
        if let Err(error) = result {
            eprintln!("gpui_ohos_shell: {error}");
            return 2;
        }
        index += 1;
    }
    let (Some(metadata), Some(out)) = (metadata, out) else {
        eprintln!(
            "usage: gpui_ohos_shell generate --metadata <ohos-app.toml> --out <dir> [--signing NAME] [--commit-sha SHA] [--cdylib PATH] [--shim PATH] [--resources DIR] [--binaries DIR] [--template DIR]"
        );
        return 2;
    };
    options.metadata = metadata;
    options.out = out;
    match generate(&options) {
        Ok(()) => {
            println!("gpui_ohos_shell: wrote {}", options.out.display());
            0
        }
        Err(error) => {
            eprintln!("gpui_ohos_shell: {error}");
            1
        }
    }
}
