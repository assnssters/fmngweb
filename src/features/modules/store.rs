//! Bounded HTTP catalogs and version-checked atomic module installs.
use super::*;
use sha2::{Digest, Sha256};
use std::cmp::Ordering as VersionOrder;

const MAX_CATALOG_BYTES: u64 = 2 * 1024 * 1024;
const MAX_VERSIONS: usize = 32;
static CATALOG_REQUESTS: Semaphore = Semaphore::const_new(4);

pub(super) fn router() -> Router<AppState> {
    Router::new()
        .route("/api/modules/store/catalog", post(catalog))
        .route("/api/modules/store/install", post(install))
}

#[derive(Clone)]
struct Release {
    version: String,
    url: reqwest::Url,
    sha256: Option<String>,
    inline: Option<Value>,
}
struct Entry {
    id: String,
    name: String,
    description: String,
    versions: Vec<Release>,
}
struct Catalog {
    source: reqwest::Url,
    name: String,
    modules: Vec<Entry>,
}

fn http_url(text: &str) -> Result<reqwest::Url> {
    if text.len() > 4096 {
        return Err(bad("repository URL is too long"));
    }
    let mut url = reqwest::Url::parse(text.trim()).map_err(|_| bad("invalid repository URL"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(bad("repository URL must use HTTP or HTTPS"));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(bad("repository URLs cannot contain credentials"));
    }
    url.set_fragment(None);
    Ok(url)
}
fn repository_url(text: &str) -> Result<reqwest::Url> {
    let url = http_url(text)?;
    if url.host_str() == Some("github.com") {
        let parts: Vec<_> = url
            .path_segments()
            .into_iter()
            .flatten()
            .filter(|s| !s.is_empty())
            .collect();
        if parts.len() == 2 {
            return http_url(&format!(
                "https://raw.githubusercontent.com/{}/{}/HEAD/",
                parts[0],
                parts[1].trim_end_matches(".git")
            ));
        }
        if parts.len() >= 4 && parts[2] == "tree" {
            return http_url(&format!(
                "https://raw.githubusercontent.com/{}/{}/{}/",
                parts[0],
                parts[1],
                parts[3..].join("/")
            ));
        }
        if parts.len() >= 5 && parts[2] == "blob" {
            return http_url(&format!(
                "https://raw.githubusercontent.com/{}/{}/{}",
                parts[0],
                parts[1],
                parts[3..].join("/")
            ));
        }
    }
    Ok(url)
}
fn field_text(value: &Value, key: &str, fallback: &str, limit: usize) -> Result<String> {
    let text = value
        .get(key)
        .map(|v| {
            v.as_str()
                .ok_or_else(|| bad(format!("{key} must be a string")))
        })
        .transpose()?
        .unwrap_or(fallback);
    if text.len() > limit || text.chars().any(|c| c.is_control()) {
        return Err(bad(format!("invalid catalog {key}")));
    }
    Ok(text.to_owned())
}
fn release(value: &Value, base: &reqwest::Url, manifest: Option<&Value>) -> Result<Release> {
    let version = field_text(value, "version", "0.0.0", 128)?;
    if version.is_empty() {
        return Err(bad("catalog version cannot be empty"));
    }
    // A direct manifest is application data, not a catalog descriptor. Fields
    // such as url/package/sha256 may belong to that application and cannot
    // redirect the package or describe a hash of their own containing JSON.
    if let Some(manifest) = manifest {
        return Ok(Release {
            version,
            url: base.clone(),
            sha256: None,
            inline: Some(manifest.clone()),
        });
    }
    let package = value["url"]
        .as_str()
        .or_else(|| value["package"].as_str())
        .or_else(|| value["manifest"].as_str());
    let url = match package {
        Some(package) => http_url(
            base.join(package)
                .map_err(|_| bad("invalid package URL"))?
                .as_str(),
        )?,
        None => return Err(bad("each catalog version requires a package URL")),
    };
    let sha256 = value
        .get("sha256")
        .map(|v| {
            let hash = v.as_str().ok_or_else(|| bad("sha256 must be a string"))?;
            if hash.len() != 64 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(bad("sha256 must contain 64 hexadecimal characters"));
            }
            Ok(hash.to_ascii_lowercase())
        })
        .transpose()?;
    Ok(Release {
        version,
        url,
        sha256,
        inline: None,
    })
}
fn parse_catalog(source: reqwest::Url, value: Value) -> Result<Catalog> {
    let direct = value.get("modules").is_none() && value.get("id").is_some();
    let values = if direct {
        vec![value.clone()]
    } else if let Some(values) = value.as_array() {
        values.clone()
    } else {
        value["modules"]
            .as_array()
            .ok_or_else(|| bad("repository must contain a modules array or a module manifest"))?
            .clone()
    };
    if values.len() > MAX_MODULES {
        return Err(bad("repository contains more than 64 modules"));
    }
    let mut ids = HashSet::new();
    let mut modules = Vec::with_capacity(values.len());
    for item in values {
        let id = field_text(&item, "id", "", 120)?;
        validate_id(&id)?;
        if !ids.insert(module_key(&id, true)) {
            return Err(bad("duplicate catalog module id"));
        }
        let name = field_text(&item, "name", &id, 256)?;
        let description = field_text(&item, "description", "", 4096)?;
        let mut versions = if direct {
            vec![release(&item, &source, Some(&item))?]
        } else if let Some(values) = item.get("versions") {
            let values = values
                .as_array()
                .ok_or_else(|| bad("versions must be an array"))?;
            if values.is_empty() || values.len() > MAX_VERSIONS {
                return Err(bad("each module requires 1 to 32 versions"));
            }
            values
                .iter()
                .map(|v| release(v, &source, None))
                .collect::<Result<Vec<_>>>()?
        } else {
            vec![release(&item, &source, None)?]
        };
        let mut labels = HashSet::new();
        if versions.iter().any(|v| !labels.insert(v.version.clone())) {
            return Err(bad("duplicate module version"));
        }
        // Semantic releases precede custom labels; each group has a total order.
        versions.sort_by(|a, b| version_order(&b.version, &a.version));
        modules.push(Entry {
            id,
            name,
            description,
            versions,
        });
    }
    let name = if value.is_object() && !direct {
        field_text(&value, "name", "Module Store", 256)?
    } else {
        "Module Store".to_owned()
    };
    Ok(Catalog {
        source,
        name,
        modules,
    })
}
async fn fetch_document(
    client: &reqwest::Client,
    url: reqwest::Url,
    limit: u64,
) -> Result<Option<(reqwest::Url, Vec<u8>)>> {
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| bad(format!("repository fetch failed: {e}")))?;
    if matches!(response.status().as_u16(), 404 | 410) {
        return Ok(None);
    }
    response = response
        .error_for_status()
        .map_err(|e| bad(format!("repository fetch failed: {e}")))?;
    let source = http_url(response.url().as_str())?;
    if response.content_length().is_some_and(|n| n > limit) {
        return Err(bad("repository exceeds size limit"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| bad(format!("repository fetch failed: {e}")))?
    {
        if bytes.len().saturating_add(chunk.len()) as u64 > limit {
            return Err(bad("repository exceeds size limit"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Some((source, bytes)))
}
async fn load_catalog(state: &ModulesState, text: &str) -> Result<Catalog> {
    let _permit = CATALOG_REQUESTS
        .try_acquire()
        .map_err(|_| conflict("Too many repository requests; retry shortly"))?;
    let url = repository_url(text)?;
    tokio::time::timeout(Duration::from_secs(30), async {
        let filename = url.path().rsplit('/').next().unwrap_or("");
        let mut directory_url = filename.is_empty() || !filename.contains('.');
        let mut directory = url.clone();
        let original = fetch_document(&state.client, url.clone(), MAX_CATALOG_BYTES).await;
        match original {
            Ok(Some((source, bytes))) => {
                directory_url |= source.path().ends_with('/');
                match serde_json::from_slice(&bytes) {
                    Ok(value) => return parse_catalog(source, value),
                    Err(_) if directory_url => directory = source, // Listing, never scraped.
                    Err(_) => return Err(bad("repository is not valid JSON")),
                }
            }
            Err(error) if !directory_url => return Err(error),
            Ok(None) if !directory_url && filename != "index.json" => {
                return Err(bad("repository document was not found"));
            }
            _ => {}
        }
        if directory_url && !directory.path().ends_with('/') {
            directory.set_path(&format!("{}/", directory.path()));
        }
        for name in ["index.json", "manifest.json", "modules/index.json"] {
            if !directory_url && name == "index.json" {
                continue; // An explicitly requested index was already missing.
            }
            let candidate = directory.join(name).map_err(|_| bad("invalid repository URL"))?;
            if let Some((source, bytes)) =
                fetch_document(&state.client, candidate, MAX_CATALOG_BYTES).await?
            {
                return parse_catalog(
                    source,
                    serde_json::from_slice(&bytes).map_err(|_| bad("repository is not valid JSON"))?,
                );
            }
        }
        Err(bad("Repository has no index.json or manifest.json (also checked modules/index.json). Use a module directory or a published catalog URL."))
    })
    .await
    .map_err(|_| bad("repository fetch timed out"))?
}
async fn installed_version(state: &ModulesState, id: &str) -> Result<Option<String>> {
    match fs::symlink_metadata(state.root.join(id)).await {
        Ok(_) => Ok(Some(
            state.manifest(id).await?["version"]
                .as_str()
                .unwrap_or("0.0.0")
                .to_owned(),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}
async fn catalog(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let source = v["url"]
        .as_str()
        .ok_or_else(|| bad("repository URL is required"))?;
    let catalog = load_catalog(&s.modules, source).await?;
    let mut entries = Vec::with_capacity(catalog.modules.len());
    for entry in catalog.modules {
        let installed = installed_version(&s.modules, &entry.id).await?;
        let versions: Vec<_> = entry
            .versions
            .iter()
            .map(|v| json!({"version":v.version,"url":v.url.as_str(),"sha256":v.sha256}))
            .collect();
        entries.push(json!({"id":entry.id,"name":entry.name,"description":entry.description,"versions":versions,"installed_version":installed}));
    }
    Ok(Json(
        json!({"source":catalog.source.as_str(),"name":catalog.name,"modules":entries}),
    ))
}

fn compare_versions(a: &str, b: &str) -> Option<VersionOrder> {
    fn parts(text: &str) -> Option<(Vec<u64>, Option<&str>)> {
        let text = text.strip_prefix('v').unwrap_or(text).split('+').next()?;
        let (core, pre) = text
            .split_once('-')
            .map_or((text, None), |(c, p)| (c, Some(p)));
        let values = core
            .split('.')
            .map(|p| p.parse::<u64>().ok())
            .collect::<Option<Vec<_>>>()?;
        if values.is_empty() || values.len() > 8 || pre.is_some_and(str::is_empty) {
            return None;
        }
        Some((values, pre))
    }
    let (a, ap) = parts(a)?;
    let (b, bp) = parts(b)?;
    for index in 0..a.len().max(b.len()) {
        let order = a.get(index).unwrap_or(&0).cmp(b.get(index).unwrap_or(&0));
        if order != VersionOrder::Equal {
            return Some(order);
        }
    }
    Some(match (ap, bp) {
        (None, None) => VersionOrder::Equal,
        (None, Some(_)) => VersionOrder::Greater,
        (Some(_), None) => VersionOrder::Less,
        (Some(a), Some(b)) => {
            let mut a = a.split('.');
            let mut b = b.split('.');
            loop {
                match (a.next(), b.next()) {
                    (None, None) => break VersionOrder::Equal,
                    (None, Some(_)) => break VersionOrder::Less,
                    (Some(_), None) => break VersionOrder::Greater,
                    (Some(a), Some(b)) => {
                        let order = match (a.parse::<u64>(), b.parse::<u64>()) {
                            (Ok(a), Ok(b)) => a.cmp(&b),
                            (Ok(_), Err(_)) => VersionOrder::Less,
                            (Err(_), Ok(_)) => VersionOrder::Greater,
                            _ => a.cmp(b),
                        };
                        if order != VersionOrder::Equal {
                            break order;
                        }
                    }
                }
            }
        }
    })
}
fn version_order(a: &str, b: &str) -> VersionOrder {
    match (compare_versions(a, a), compare_versions(b, b)) {
        (Some(_), Some(_)) => compare_versions(a, b).unwrap_or(VersionOrder::Equal),
        (Some(_), None) => VersionOrder::Greater,
        (None, Some(_)) => VersionOrder::Less,
        (None, None) => a.cmp(b),
    }
}
async fn check_source(
    state: &ModulesState,
    id: &str,
    source: &reqwest::Url,
    version: Option<&str>,
) -> Result<()> {
    if version.is_none() {
        return Ok(());
    }
    let path = resolve(&state.dir(id)?, ".store.json")?;
    match read_limited(&path, 16 * 1024, "store metadata").await {
        Ok(bytes) => {
            let metadata: Value = serde_json::from_slice(&bytes)?;
            if metadata["version"].as_str() == version
                && metadata["source"].as_str() != Some(source.as_str())
            {
                return Err(conflict(
                    "Module belongs to another repository; use its original repository or uninstall it first",
                ));
            }
        }
        Err(error) if error.0 == StatusCode::NOT_FOUND => {}
        Err(error) => return Err(error),
    }
    Ok(())
}
fn check_version(
    current: Option<&str>,
    expected: &Value,
    selected: &str,
    allow_downgrade: bool,
) -> Result<()> {
    let expected = match expected {
        Value::Null => None,
        Value::String(s) => Some(s.as_str()),
        _ => return Err(bad("expected_version must be a string or null")),
    };
    if current != expected {
        return Err(conflict(
            "Installed module changed; refresh the store before retrying",
        ));
    }
    if let Some(current) = current {
        if current == selected {
            return Err(conflict("This module version is already installed"));
        }
        if !allow_downgrade && compare_versions(selected, current) == Some(VersionOrder::Less) {
            return Err(conflict(
                "Older module version refused; explicitly allow the downgrade",
            ));
        }
    }
    Ok(())
}
async fn download_package(s: &AppState, release: &Release) -> Result<(TempFile, reqwest::Url)> {
    let runtime = s.root.join(".runtime");
    fs::create_dir_all(&runtime).await?;
    let temp = TempFile(runtime.join(format!("module-store-{}", crate::random_id())));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp.0)
        .await?;
    let mut hash = Sha256::new();
    let mut source = release.url.clone();
    if let Some(manifest) = &release.inline {
        let bytes = serde_json::to_vec(manifest)?;
        hash.update(&bytes);
        file.write_all(&bytes).await?;
    } else {
        let mut response = s
            .modules
            .client
            .get(release.url.clone())
            .send()
            .await
            .map_err(|e| bad(format!("package download failed: {e}")))?
            .error_for_status()
            .map_err(|e| bad(format!("package download failed: {e}")))?;
        source = http_url(response.url().as_str())?;
        if response
            .content_length()
            .is_some_and(|n| n > MAX_PACKAGE_BYTES)
        {
            return Err(bad("package exceeds 128 MiB limit"));
        }
        let mut total = 0u64;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| bad(format!("package download failed: {e}")))?
        {
            total = total.saturating_add(chunk.len() as u64);
            if total > MAX_PACKAGE_BYTES {
                return Err(bad("package exceeds 128 MiB limit"));
            }
            hash.update(&chunk);
            file.write_all(&chunk).await?;
        }
    }
    file.flush().await?;
    drop(file);
    if release
        .sha256
        .as_ref()
        .is_some_and(|expected| format!("{:x}", hash.finalize()) != *expected)
    {
        return Err(bad("package SHA-256 mismatch"));
    }
    Ok((temp, source))
}
fn stage_download(root: &FsPath, package: &FsPath) -> Result<(StagedModule, bool)> {
    let mut header = [0; 2];
    let mut file = std::fs::File::open(package)?;
    let size = file.read(&mut header)?;
    if size == 2 && header == *b"PK" {
        return stage_module(root, package).map(|stage| (stage, false));
    }
    if file.metadata()?.len() > 1024 * 1024 {
        return Err(bad("JSON manifest exceeds 1 MiB limit"));
    }
    let bytes = std::fs::read(package)?;
    let manifest: Value = serde_json::from_slice(&bytes)
        .map_err(|_| bad("package must be a JSON manifest or ZIP"))?;
    if !manifest.is_object() {
        return Err(bad("manifest must be a JSON object"));
    }
    let id = manifest["id"].as_str().unwrap_or("").to_owned();
    validate_id(&id)?;
    let stage = StagedModule {
        id,
        directory: root.join(format!(".import-{}", crate::random_id())),
    };
    std::fs::create_dir(&stage.directory)?;
    std::fs::write(stage.directory.join("manifest.json"), bytes)?;
    Ok((stage, true))
}
fn manifest_files(manifest: &Value) -> Result<Vec<String>> {
    let mut names = Vec::new();
    if let Some(entry) = manifest.get("entry") {
        names.push(
            entry
                .as_str()
                .ok_or_else(|| bad("manifest entry must be a string"))?,
        );
    }
    let gui = &manifest["gui"];
    if gui["html"]
        .as_str()
        .or_else(|| manifest["html"].as_str())
        .is_none()
    {
        if let Some(file) = gui.get("file") {
            names.push(
                file.as_str()
                    .ok_or_else(|| bad("gui.file must be a string"))?,
            );
        } else if gui["kind"]
            .as_str()
            .or_else(|| gui["type"].as_str())
            .is_some_and(|kind| kind.eq_ignore_ascii_case("html"))
        {
            names.push("gui.html");
        }
    }
    if let Some(files) = manifest.get("files") {
        let files = files
            .as_array()
            .ok_or_else(|| bad("manifest files must be an array of paths"))?;
        if files.len() > 64 {
            return Err(bad(
                "JSON modules support at most 64 companion files; use a ZIP for larger packages",
            ));
        }
        for file in files {
            names.push(
                file.as_str()
                    .ok_or_else(|| bad("manifest files must be an array of paths"))?,
            );
        }
    }
    let mut paths: Vec<String> = Vec::new();
    for name in names {
        if name.len() > 4096
            || name.split('/').any(|part| {
                matches!(part, "." | "..") || part.len() > 255 || !portable_component(part)
            })
        {
            return Err(bad(
                "companion files must use relative paths inside the module directory",
            ));
        }
        let key = name.to_lowercase();
        if matches!(key.split('/').next(), Some("manifest.json" | ".store.json")) {
            return Err(bad("companion file conflicts with module metadata"));
        }
        if paths.iter().any(|path| path == name) {
            continue;
        }
        if paths.iter().any(|path| {
            let previous = path.to_lowercase();
            previous == key
                || previous.starts_with(&format!("{key}/"))
                || key.starts_with(&format!("{previous}/"))
        }) {
            return Err(bad("duplicate or conflicting companion file paths"));
        }
        paths.push(name.to_owned());
        if paths.len() > 64 {
            return Err(bad(
                "JSON modules support at most 64 companion files; use a ZIP for larger packages",
            ));
        }
    }
    Ok(paths)
}
fn companion_url(source: &reqwest::Url, name: &str) -> Result<reqwest::Url> {
    let mut url = source.join(".").map_err(|_| bad("invalid manifest URL"))?;
    url.path_segments_mut()
        .map_err(|_| bad("invalid manifest URL"))?
        .pop_if_empty()
        .extend(name.split('/'));
    Ok(url)
}
async fn download_manifest_files(
    client: &reqwest::Client,
    source: &reqwest::Url,
    stage: &StagedModule,
    manifest: &Value,
) -> Result<()> {
    let paths = manifest_files(manifest)?;
    let mut total = fs::metadata(stage.directory.join("manifest.json"))
        .await?
        .len();
    for name in paths {
        let url = companion_url(source, &name)?;
        let mut response = client
            .get(url)
            .send()
            .await
            .map_err(|e| bad(format!("companion file download failed ({name}): {e}")))?
            .error_for_status()
            .map_err(|e| bad(format!("companion file download failed ({name}): {e}")))?;
        http_url(response.url().as_str())?;
        if response
            .content_length()
            .is_some_and(|size| size > MAX_PACKAGE_BYTES.saturating_sub(total))
        {
            return Err(bad("module and companion files exceed 128 MiB limit"));
        }
        let target = stage.directory.join(&name);
        fs::create_dir_all(target.parent().unwrap()).await?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .await?;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|e| bad(format!("companion file download failed ({name}): {e}")))?
        {
            total = total.saturating_add(chunk.len() as u64);
            if total > MAX_PACKAGE_BYTES {
                return Err(bad("module and companion files exceed 128 MiB limit"));
            }
            file.write_all(&chunk).await?;
        }
        file.flush().await?;
        #[cfg(unix)]
        if manifest["entry"].as_str() == Some(name.as_str()) {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).await?;
        }
    }
    Ok(())
}
async fn install(State(s): State<AppState>, Json(v): Json<Value>) -> Result<Json<Value>> {
    let source = v["url"]
        .as_str()
        .ok_or_else(|| bad("repository URL is required"))?;
    let id = id(&v)?.to_owned();
    let selected = v["version"]
        .as_str()
        .ok_or_else(|| bad("version is required"))?
        .to_owned();
    let expected = v
        .get("expected_version")
        .ok_or_else(|| bad("expected_version is required"))?
        .clone();
    let allow_downgrade = v["allow_downgrade"].as_bool().unwrap_or(false);
    let slot = s.modules.package_slot()?;
    let catalog = load_catalog(&s.modules, source).await?;
    let entry = catalog
        .modules
        .into_iter()
        .find(|m| m.id == id)
        .ok_or_else(|| notfound("module not found in repository"))?;
    let release = entry
        .versions
        .into_iter()
        .find(|r| r.version == selected)
        .ok_or_else(|| notfound("version not found in repository"))?;
    let current = installed_version(&s.modules, &id).await?;
    check_version(current.as_deref(), &expected, &selected, allow_downgrade)?;
    check_source(&s.modules, &id, &catalog.source, current.as_deref()).await?;
    let (temp, package_source) =
        tokio::time::timeout(Duration::from_secs(600), download_package(&s, &release))
            .await
            .map_err(|_| bad("package download timed out"))??;
    fs::create_dir_all(&s.modules.root).await?;
    let root = s.modules.root.clone();
    let ((stage, json_package), temp, slot) = tokio::task::spawn_blocking(move || {
        Ok::<_, ApiError>((stage_download(&root, &temp.0)?, temp, slot))
    })
    .await
    .map_err(|e| bad(e.to_string()))??;
    if stage.id != id {
        return Err(bad(
            "package manifest id does not match the selected module",
        ));
    }
    let bytes = read_limited(
        &stage.directory.join("manifest.json"),
        1024 * 1024,
        "manifest",
    )
    .await?;
    let manifest: Value = serde_json::from_slice(&bytes)?;
    if manifest["version"].as_str().unwrap_or("0.0.0") != selected {
        return Err(bad(
            "package manifest version does not match the selected version",
        ));
    }
    if json_package {
        tokio::time::timeout(
            Duration::from_secs(600),
            download_manifest_files(&s.modules.client, &package_source, &stage, &manifest),
        )
        .await
        .map_err(|_| bad("companion file download timed out"))??;
    }
    let operation = s.modules.operation(&id)?;
    if s.modules.is_running(&id).await {
        return Err(conflict("Module is running; stop it before updating"));
    }
    let current = installed_version(&s.modules, &id).await?;
    check_version(current.as_deref(), &expected, &selected, allow_downgrade)?;
    check_source(&s.modules, &id, &catalog.source, current.as_deref()).await?;
    fs::write(
        stage.directory.join(".store.json"),
        serde_json::to_vec(&json!({"source":catalog.source.as_str(),"version":selected}))?,
    )
    .await?;
    let root = s.modules.root.clone();
    let updated = tokio::task::spawn_blocking(move || {
        let (_operation, _slot, _temp) = (operation, slot, temp);
        install_staged(&root, &stage, expected.as_str().map(|_| id.as_str()))
    })
    .await
    .map_err(|e| bad(e.to_string()))??;
    Ok(Json(
        json!({"status":"ok","module_id":entry.id,"version":selected,"updated":updated}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_normalizes_relative_urls_and_sorts_numeric_versions() {
        let catalog = parse_catalog(http_url("http://localhost:8000/repo/index.json").unwrap(),json!({"name":"Kho tiếng Việt","modules":[{"id":"qemu","versions":[{"version":"1.2.0","url":"qemu-1.json"},{"version":"1.10.0","package":"../qemu.zip"}]}]})).unwrap();
        assert_eq!(catalog.modules[0].versions[0].version, "1.10.0");
        assert_eq!(
            catalog.modules[0].versions[0].url.as_str(),
            "http://localhost:8000/qemu.zip"
        );
        assert_eq!(catalog.name, "Kho tiếng Việt");
    }
    #[test]
    fn direct_manifest_is_a_single_downloadable_release() {
        let catalog = parse_catalog(
            http_url("https://example.test/manifest.json").unwrap(),
            json!({"id":"direct","version":"2.0","html":"<p>Hello</p>"}),
        )
        .unwrap();
        assert_eq!(
            catalog.modules[0].versions[0].inline.as_ref().unwrap()["html"],
            "<p>Hello</p>"
        );
    }
    #[test]
    fn direct_manifest_application_fields_cannot_redirect_or_hash_the_package() {
        let manifest = json!({"id":"direct","version":"2.0","url":"file:///application-url","package":{"application":"value"},"sha256":"application-owned-field","versions":["application-owned-version"],"html":"<p>Hello</p>"});
        let source = http_url("https://example.test/manifest.json").unwrap();
        let catalog = parse_catalog(source.clone(), manifest.clone()).unwrap();
        let release = &catalog.modules[0].versions[0];
        assert_eq!(release.url, source);
        assert_eq!(release.sha256, None);
        assert_eq!(release.inline.as_ref(), Some(&manifest));
    }
    #[test]
    fn catalogs_reject_duplicate_ids_versions_hashes_and_non_http_packages() {
        for value in [
            json!({"modules":[{"id":"x","version":"1","url":"file:///tmp/a"}]}),
            json!({"modules":[{"id":"x","version":"1","url":"x","sha256":"bad"}]}),
            json!({"modules":[{"id":"x","versions":[{"version":"1","url":"x"},{"version":"1","url":"y"}]}]}),
            json!({"modules":[{"id":"x","version":"1","url":"x"},{"id":"X","version":"2","url":"y"}]}),
        ] {
            assert!(
                parse_catalog(http_url("https://example.test/index.json").unwrap(), value).is_err()
            );
        }
        assert!(http_url("https://name:secret@example.test/index.json").is_err());
    }
    #[test]
    fn optimistic_version_checks_reject_stale_and_accidental_downgrades() {
        assert!(check_version(None, &Value::Null, "1.0", false).is_ok());
        assert_eq!(
            check_version(Some("2.0"), &Value::Null, "3.0", false)
                .unwrap_err()
                .0,
            StatusCode::CONFLICT
        );
        assert!(check_version(Some("2.0"), &json!("2.0"), "1.0", false).is_err());
        assert!(check_version(Some("2.0"), &json!("2.0"), "1.0", true).is_ok());
        assert!(check_version(Some("1.0"), &json!("1.0"), "2.0", false).is_ok());
        assert!(check_version(Some("2.0"), &json!("2.0"), "2.0", true).is_err());
        assert_eq!(
            compare_versions("1.0.0-rc.10", "1.0.0-rc.2"),
            Some(VersionOrder::Greater)
        );
        assert_eq!(
            compare_versions("1.0.0", "1.0.0-rc.2"),
            Some(VersionOrder::Greater)
        );
    }
    #[test]
    fn github_repository_and_blob_urls_use_raw_catalogs() {
        assert_eq!(
            repository_url("https://github.com/owner/repo")
                .unwrap()
                .as_str(),
            "https://raw.githubusercontent.com/owner/repo/HEAD/"
        );
        assert_eq!(
            repository_url("https://github.com/owner/repo/blob/main/store/catalog.json")
                .unwrap()
                .as_str(),
            "https://raw.githubusercontent.com/owner/repo/main/store/catalog.json"
        );
        assert_eq!(
            repository_url("https://github.com/owner/repo/tree/main/modules/qemu")
                .unwrap()
                .as_str(),
            "https://raw.githubusercontent.com/owner/repo/main/modules/qemu/"
        );
        assert_eq!(
            repository_url("https://github.com/owner/repo.git/")
                .unwrap()
                .as_str(),
            "https://raw.githubusercontent.com/owner/repo/HEAD/"
        );
    }
    #[test]
    fn companion_paths_are_bounded_confined_and_encoded_literally() {
        let source = http_url("https://example.test/repo/manifest.json?token=unused").unwrap();
        let name = "tài nguyên/gui ' #%25.html";
        let manifest =
            json!({"entry":"run.sh", "gui":{"file":name}, "files":["run.sh", "styles/main.css"]});
        assert_eq!(
            manifest_files(&manifest).unwrap(),
            ["run.sh", name, "styles/main.css"]
        );
        assert_eq!(
            companion_url(&source, name).unwrap().as_str(),
            "https://example.test/repo/t%C3%A0i%20nguy%C3%AAn/gui%20'%20%23%2525.html"
        );
        for name in [
            "",
            "../escape",
            "/absolute",
            "a/../b",
            "a/./b",
            "C:/run",
            "a\\b",
            "manifest.json",
            ".STORE.json",
            "manifest.json/child",
            ".store.json/child",
        ] {
            assert!(manifest_files(&json!({"files":[name]})).is_err(), "{name}");
        }
        assert!(manifest_files(&json!({"files":["a", "a/b"]})).is_err());
        assert!(manifest_files(&json!({"files":["GUI.html", "gui.html"]})).is_err());
        assert!(manifest_files(&json!({"files": vec!["a"; 65]})).is_err());
        assert_eq!(
            manifest_files(&json!({"gui":{"kind":"HTML"}})).unwrap(),
            ["gui.html"]
        );
        assert!(
            manifest_files(&json!({"html":"inline", "gui":{"file":"../unused"}}))
                .unwrap()
                .is_empty()
        );
    }
}
