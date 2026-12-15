//! Chrome extensions from the Chrome Web Store. Each one lives unpacked in
//! `extensions/<id>` with the store's public key written into its manifest, so it keeps
//! its store ID: sites such as Proton's sign-in pages only talk to that ID. The list and
//! who's on or off is kept in `extensions/extensions.json`; native::install_extensions
//! loads them into the tabs' WebView2 profile.

use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// Sent to the store as the browser version, which picks the extension version it serves.
const CHROME_VERSION: &str = "143.0";
/// Biggest package we download.
const MAX_CRX: u64 = 200 * 1024 * 1024;
/// How often installed extensions are checked for a new version.
const UPDATE_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Extension {
    pub id: String,
    pub name: String,
    pub version: String,
    pub enabled: bool,
}

pub struct ExtensionStore {
    dir: PathBuf,
    list: Mutex<Vec<Extension>>,
    shortcuts: Mutex<Vec<(Keys, String)>>,
}

/// A key with its modifiers. `key` is a Windows virtual-key code.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Keys {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: u32,
}

impl ExtensionStore {
    pub fn load(dir: PathBuf) -> Self {
        let list: Vec<Extension> = fs::read_to_string(dir.join("extensions.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        let store = Self {
            dir,
            list: Mutex::new(Vec::new()),
            shortcuts: Mutex::new(Vec::new()),
        };
        store.read_shortcuts(&list);
        *store.list.lock().unwrap() = list;
        store
    }

    pub fn list(&self) -> Vec<Extension> {
        self.list.lock().unwrap().clone()
    }

    pub fn folder(&self, id: &str) -> PathBuf {
        self.dir.join(id)
    }

    /// Unpacks a package from download(). Doesn't touch WebView2: the caller loads it.
    pub fn install_crx(&self, id: &str, crx: &[u8]) -> Result<Extension, String> {
        let package = parse_crx(crx)?;
        if package.id != id {
            return Err(format!("the store sent {} instead of {id}", package.id));
        }

        // Unpacked next to the final folder, then swapped in, so a failed install
        // leaves the old version alone.
        let tmp = self.dir.join(format!("{id}.tmp"));
        let _ = fs::remove_dir_all(&tmp);
        unpack(package.archive, &tmp)?;
        let (name, version) = write_key(&tmp, &package.public_key)?;
        let folder = self.folder(id);
        if folder.exists() {
            fs::remove_dir_all(&folder).map_err(|e| e.to_string())?;
        }
        fs::rename(&tmp, &folder).map_err(|e| e.to_string())?;

        let mut list = self.list.lock().unwrap();
        let enabled = list.iter().find(|e| e.id == id).is_none_or(|e| e.enabled);
        let extension = Extension {
            id: id.to_string(),
            name,
            version,
            enabled,
        };
        list.retain(|e| e.id != id);
        list.push(extension.clone());
        self.save(&list);
        Ok(extension)
    }

    pub fn remove(&self, id: &str) {
        let mut list = self.list.lock().unwrap();
        list.retain(|e| e.id != id);
        self.save(&list);
        let _ = fs::remove_dir_all(self.folder(id));
    }

    /// The toolbar popup's page, relative to the extension's folder.
    pub fn popup(&self, id: &str) -> Option<String> {
        popup_page(&self.manifest(id)?)
    }

    /// The enabled extension whose popup shortcut (its `_execute_action` command) is `keys`.
    pub fn shortcut(&self, keys: Keys) -> Option<String> {
        self.shortcuts
            .lock()
            .unwrap()
            .iter()
            .find(|(k, _)| *k == keys)
            .map(|(_, id)| id.clone())
    }

    fn manifest(&self, id: &str) -> Option<Value> {
        let text = fs::read_to_string(self.folder(id).join("manifest.json")).ok()?;
        serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
    }

    /// Popup shortcuts of the enabled extensions in `list`, read once per change instead
    /// of on every key press.
    fn read_shortcuts(&self, list: &[Extension]) {
        let shortcuts = list
            .iter()
            .filter(|e| e.enabled)
            .filter_map(|e| Some((popup_shortcut(&self.manifest(&e.id)?)?, e.id.clone())))
            .collect();
        *self.shortcuts.lock().unwrap() = shortcuts;
    }

    /// The extension's icon as a data URL, picked for about `size` px. The browser's own
    /// pages run without extensions, so they can't load chrome-extension:// images.
    pub fn icon(&self, id: &str, size: u32) -> Option<String> {
        let folder = self.folder(id);
        let text = fs::read_to_string(folder.join("manifest.json")).ok()?;
        let manifest: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
        let path = pick_icon(&manifest, size)?;
        let bytes = fs::read(folder.join(path.trim_start_matches('/'))).ok()?;
        let mime = match Path::new(&path)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("svg") => "image/svg+xml",
            Some("jpg" | "jpeg") => "image/jpeg",
            Some("webp") => "image/webp",
            Some("gif") => "image/gif",
            _ => "image/png",
        };
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        Some(format!("data:{mime};base64,{data}"))
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        let mut list = self.list.lock().unwrap();
        let extension = list
            .iter_mut()
            .find(|e| e.id == id)
            .ok_or("extension not installed")?;
        extension.enabled = enabled;
        self.save(&list);
        Ok(())
    }

    /// Whether a day has passed since the last update check (see `checked_for_updates`).
    pub fn update_check_due(&self) -> bool {
        let last = fs::read_to_string(self.dir.join("last-update-check"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        last.is_none_or(|last| now.as_secs().saturating_sub(last) >= UPDATE_INTERVAL.as_secs())
    }

    pub fn checked_for_updates(&self) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        let _ = fs::create_dir_all(&self.dir);
        let _ = fs::write(
            self.dir.join("last-update-check"),
            now.as_secs().to_string(),
        );
    }

    fn save(&self, list: &[Extension]) {
        self.read_shortcuts(list);
        let _ = fs::create_dir_all(&self.dir);
        if let Ok(json) = serde_json::to_string_pretty(list) {
            if let Err(e) = fs::write(self.dir.join("extensions.json"), json) {
                eprintln!("[ext] could not save the list: {e}");
            }
        }
    }
}

/// The extension ID in a Chrome Web Store link, or a bare ID.
pub fn parse_store_input(input: &str) -> Option<String> {
    let input = input.trim();
    if is_id(input) {
        return Some(input.to_string());
    }
    let url = tauri::Url::parse(input).ok()?;
    let store = matches!(
        url.host_str(),
        Some("chromewebstore.google.com" | "chrome.google.com")
    );
    if !store {
        return None;
    }
    url.path_segments()?
        .filter(|s| is_id(s))
        .last()
        .map(str::to_string)
}

fn is_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| (b'a'..=b'p').contains(&b))
}

/// Chrome's extension ID: the first 16 bytes of the key's SHA-256, written with a-p.
pub fn extension_id(public_key: &[u8]) -> String {
    id_from_bytes(&Sha256::digest(public_key)[..16])
}

fn id_from_bytes(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|b| [b >> 4, b & 0xf])
        .map(|n| (b'a' + n) as char)
        .collect()
}

pub fn download(id: &str) -> Result<Vec<u8>, String> {
    let url = format!(
        "https://clients2.google.com/service/update2/crx?response=redirect\
         &prodversion={CHROME_VERSION}&acceptformat=crx2,crx3&x=id%3D{id}%26uc"
    );
    let response = ureq::get(&url)
        .timeout(Duration::from_secs(60))
        .call()
        .map_err(|e| format!("download failed: {e}"))?;
    let mut crx = Vec::new();
    response
        .into_reader()
        .take(MAX_CRX)
        .read_to_end(&mut crx)
        .map_err(|e| format!("download failed: {e}"))?;
    Ok(crx)
}

/// Asks the store whether there's a newer version than `version`.
pub fn update_available(id: &str, version: &str) -> Result<bool, String> {
    let url = format!(
        "https://clients2.google.com/service/update2/crx?response=updatecheck\
         &prodversion={CHROME_VERSION}&acceptformat=crx2,crx3&x=id%3D{id}%26v%3D{version}%26uc"
    );
    let xml = ureq::get(&url)
        .timeout(Duration::from_secs(15))
        .call()
        .and_then(|r| Ok(r.into_string()?))
        .map_err(|e| format!("update check failed: {e}"))?;
    Ok(offered_version(&xml).is_some_and(|offered| newer(&offered, version)))
}

/// The version in the store's update check answer, if it offers one:
/// `<updatecheck … status="ok" version="1.46.0"/>`. "noupdate" offers none.
fn offered_version(xml: &str) -> Option<String> {
    let start = xml.find("<updatecheck")?;
    let element = &xml[start..start + xml[start..].find('>')?];
    let attribute = |name: &str| {
        let key = format!(" {name}=\"");
        let at = element.find(&key)? + key.len();
        Some(&element[at..at + element[at..].find('"')?])
    };
    (attribute("status")? == "ok").then(|| attribute("version").map(str::to_string))?
}

/// Whether dotted version `a` is newer than `b` ("1.10.0" > "1.9.2").
fn newer(a: &str, b: &str) -> bool {
    let parts = |v: &str| -> Vec<u64> { v.split('.').map(|p| p.parse().unwrap_or(0)).collect() };
    let (mut a, mut b) = (parts(a), parts(b));
    let len = a.len().max(b.len());
    a.resize(len, 0);
    b.resize(len, 0);
    a > b
}

pub struct Package<'a> {
    pub id: String,
    pub public_key: Vec<u8>,
    pub archive: &'a [u8],
}

/// Reads a CRX3 file: the zip inside, and the public key whose ID the store signed.
/// The header holds Google's key too; only the one matching the signed ID is the extension's.
pub fn parse_crx(data: &[u8]) -> Result<Package<'_>, String> {
    let bad = || "not a Chrome extension package".to_string();
    if data.len() < 12 || &data[..4] != b"Cr24" {
        return Err(bad());
    }
    if u32::from_le_bytes(data[4..8].try_into().unwrap()) != 3 {
        return Err("unsupported extension package version".into());
    }
    let header_len = u32::from_le_bytes(data[8..12].try_into().unwrap()) as usize;
    let header = data.get(12..12 + header_len).ok_or_else(bad)?;
    let archive = &data[12 + header_len..];

    // CrxFileHeader: 2 = RSA proofs, 3 = ECDSA proofs, each {1: public key, 2: signature};
    // 10000 = signed data {1: crx_id}.
    let mut keys = Vec::new();
    let mut signed_id = None;
    for (field, value) in proto_fields(header).ok_or_else(bad)? {
        match field {
            2 | 3 => {
                for (f, v) in proto_fields(value).ok_or_else(bad)? {
                    if f == 1 {
                        keys.push(v);
                    }
                }
            }
            10000 => {
                for (f, v) in proto_fields(value).ok_or_else(bad)? {
                    if f == 1 {
                        signed_id = Some(id_from_bytes(v));
                    }
                }
            }
            _ => {}
        }
    }
    let id = signed_id.ok_or_else(bad)?;
    let key = keys
        .into_iter()
        .find(|k| extension_id(k) == id)
        .ok_or("the package's key doesn't match its ID")?;
    Ok(Package {
        id,
        public_key: key.to_vec(),
        archive,
    })
}

/// The length-delimited fields of a protobuf message (all a CRX header uses).
/// None if the message is malformed or uses another wire type.
fn proto_fields(mut buf: &[u8]) -> Option<Vec<(u64, &[u8])>> {
    let mut fields = Vec::new();
    while !buf.is_empty() {
        let tag = varint(&mut buf)?;
        if tag & 7 != 2 {
            return None;
        }
        let len = usize::try_from(varint(&mut buf)?).ok()?;
        let value = buf.get(..len)?;
        fields.push((tag >> 3, value));
        buf = &buf[len..];
    }
    Some(fields)
}

fn varint(buf: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = buf.split_first()?;
        *buf = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// Extracts the zip into `dir`, refusing paths that would land outside it.
fn unpack(archive: &[u8], dir: &Path) -> Result<(), String> {
    let mut zip = zip::ZipArchive::new(Cursor::new(archive)).map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).map_err(|e| e.to_string())?;
        let name = file
            .enclosed_name()
            .ok_or_else(|| format!("unsafe path in package: {:?}", file.name()))?;
        let path = dir.join(name);
        if file.is_dir() {
            fs::create_dir_all(&path).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = fs::File::create(&path).map_err(|e| e.to_string())?;
        std::io::copy(&mut file, &mut out).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Puts the store key into the unpacked manifest and returns the extension's name and version.
fn write_key(dir: &Path, public_key: &[u8]) -> Result<(String, String), String> {
    let path = dir.join("manifest.json");
    let text = fs::read_to_string(&path).map_err(|e| format!("no manifest: {e}"))?;
    // Some manifests start with a byte order mark, which serde_json rejects.
    let mut manifest: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("bad manifest: {e}"))?;
    let object = manifest.as_object_mut().ok_or("bad manifest")?;
    object.insert(
        "key".into(),
        base64::engine::general_purpose::STANDARD
            .encode(public_key)
            .into(),
    );
    let json = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    fs::write(&path, json).map_err(|e| e.to_string())?;

    let raw_name = manifest["name"].as_str().unwrap_or_default();
    let messages = manifest["default_locale"].as_str().and_then(|locale| {
        let file = dir.join("_locales").join(locale).join("messages.json");
        let text = fs::read_to_string(file).ok()?;
        serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).ok()
    });
    let name = localized(raw_name, messages.as_ref());
    let version = manifest["version"].as_str().unwrap_or_default().to_string();
    Ok((name, version))
}

/// The manifest's icon closest to `size` px: the smallest at least that big, else the
/// biggest. Looks at `icons` and the toolbar button's `default_icon`. Paths that climb out
/// of the extension's folder are ignored.
/// The shortcut that opens the popup: `commands._execute_action` (Manifest V3) or
/// `_execute_browser_action` (V2), its Windows key if it names one.
fn popup_shortcut(manifest: &Value) -> Option<Keys> {
    let commands = &manifest["commands"];
    let command = [
        &commands["_execute_action"],
        &commands["_execute_browser_action"],
    ]
    .into_iter()
    .find(|c| c.is_object())?;
    let suggested = &command["suggested_key"];
    let keys = suggested
        .as_str()
        .or_else(|| suggested["windows"].as_str())
        .or_else(|| suggested["default"].as_str())?;
    parse_keys(keys)
}

/// Chrome's shortcut format, such as "Ctrl+Shift+X". Like Chrome, Ctrl or Alt is required.
fn parse_keys(text: &str) -> Option<Keys> {
    let mut keys = Keys {
        ctrl: false,
        alt: false,
        shift: false,
        key: 0,
    };
    let mut parts = text.split('+').map(str::trim).peekable();
    while let Some(part) = parts.next() {
        if parts.peek().is_some() {
            match part {
                "Ctrl" => keys.ctrl = true,
                "Alt" => keys.alt = true,
                "Shift" => keys.shift = true,
                _ => return None,
            }
            continue;
        }
        keys.key = match part {
            "Comma" => 0xBC,
            "Period" => 0xBE,
            "Home" => 0x24,
            "End" => 0x23,
            "PageUp" => 0x21,
            "PageDown" => 0x22,
            "Space" => 0x20,
            "Insert" => 0x2D,
            "Delete" => 0x2E,
            "Up" => 0x26,
            "Down" => 0x28,
            "Left" => 0x25,
            "Right" => 0x27,
            _ if part.len() == 1 && part.chars().all(|c| c.is_ascii_alphanumeric()) => {
                u32::from(part.to_ascii_uppercase().as_bytes()[0])
            }
            _ => match part.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
                Some(n @ 1..=12) => 0x6F + n,
                _ => return None,
            },
        };
    }
    (keys.key != 0 && (keys.ctrl || keys.alt)).then_some(keys)
}

/// `action.default_popup` (Manifest V3) or `browser_action.default_popup` (V2).
fn popup_page(manifest: &Value) -> Option<String> {
    let page = manifest["action"]["default_popup"]
        .as_str()
        .or_else(|| manifest["browser_action"]["default_popup"].as_str())?
        .trim_start_matches('/');
    let escapes = page.split(['/', '\\']).any(|part| part == "..");
    (!page.is_empty() && !escapes).then(|| page.to_string())
}

fn pick_icon(manifest: &Value, size: u32) -> Option<String> {
    let mut icons = Vec::new();
    for entry in [&manifest["icons"], &manifest["action"]["default_icon"]] {
        match entry {
            Value::Object(map) => {
                for (px, path) in map {
                    if let (Ok(px), Some(path)) = (px.parse::<u32>(), path.as_str()) {
                        icons.push((px, path));
                    }
                }
            }
            Value::String(path) => icons.push((0, path.as_str())),
            _ => {}
        }
    }
    icons.retain(|(_, path)| !path.split(['/', '\\']).any(|part| part == ".."));
    icons
        .iter()
        .filter(|(px, _)| *px >= size)
        .min_by_key(|(px, _)| *px)
        .or_else(|| icons.iter().max_by_key(|(px, _)| *px))
        .map(|(_, path)| path.to_string())
}

/// A manifest string, with "__MSG_x__" looked up in the default locale's messages
/// (keys are case-insensitive).
fn localized(text: &str, messages: Option<&Value>) -> String {
    let key = text
        .strip_prefix("__MSG_")
        .and_then(|rest| rest.strip_suffix("__"));
    let (Some(key), Some(Value::Object(messages))) = (key, messages) else {
        return text.to_string();
    };
    messages
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .and_then(|(_, v)| v["message"].as_str())
        .unwrap_or(text)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Proton Pass's public key, from the Chrome Web Store.
    const PROTON_KEY: &str = "MIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8AMIIBCgKCAQEAiZt8pKnvrDkvOuKzjfj1TtrPc0lwlUc/pvAOAoLmtQ9i5IdVisA7m4zqLKFONapyI3FWPsThpGRteYpLSgIf0LY8E2TGCHRDobYMLagS7OAbVySapvYCqj4LBQ7EOSYNVOEOUgyTAWqDB4udB6vgQXkRV6f2n2hAsAvrkutW1U4Unovg1zksp24bOTwyOxM5rJ6vbqGVzuhiblqaOpinmN+TQ53+8xCmVduWrQCMO3I+/hOPmw6S9nPMFj1Wsc+qIsNMCLT8kEGRGa51gw7ZK7TaYQ1MGB/O+lbUjcL5bjYYvcYXA7bL3Ol8vhSLN5yhhxox9w19O/+bwoyib4OAHQIDAQAB";
    const PROTON_ID: &str = "ghmbeldphafepmbegfdlkpapadhbakde";

    fn proton_key() -> Vec<u8> {
        base64::engine::general_purpose::STANDARD
            .decode(PROTON_KEY)
            .unwrap()
    }

    fn proto_bytes(field: u64, value: &[u8]) -> Vec<u8> {
        fn put_varint(out: &mut Vec<u8>, mut v: u64) {
            while v >= 0x80 {
                out.push((v as u8) | 0x80);
                v >>= 7;
            }
            out.push(v as u8);
        }
        let mut out = Vec::new();
        put_varint(&mut out, field << 3 | 2);
        put_varint(&mut out, value.len() as u64);
        out.extend_from_slice(value);
        out
    }

    fn zip_of(files: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, content) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(content.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    /// A CRX3 with Google's key first and the extension's key second, as the store sends them.
    fn crx(signed_id_key: &[u8], keys: &[&[u8]], archive: &[u8]) -> Vec<u8> {
        let mut header = Vec::new();
        for key in keys {
            let mut proof = proto_bytes(1, key);
            proof.extend(proto_bytes(2, b"signature"));
            header.extend(proto_bytes(2, &proof));
        }
        let crx_id = &Sha256::digest(signed_id_key)[..16];
        header.extend(proto_bytes(10000, &proto_bytes(1, crx_id)));

        let mut out = b"Cr24".to_vec();
        out.extend(3u32.to_le_bytes());
        out.extend((header.len() as u32).to_le_bytes());
        out.extend(header);
        out.extend_from_slice(archive);
        out
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("browser-ext-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn id_of_proton_pass_key() {
        assert_eq!(extension_id(&proton_key()), PROTON_ID);
    }

    #[test]
    fn store_links_and_bare_ids() {
        let want = Some(PROTON_ID.to_string());
        assert_eq!(parse_store_input(PROTON_ID), want);
        assert_eq!(
            parse_store_input(&format!(
                "https://chromewebstore.google.com/detail/proton-pass-free-password/{PROTON_ID}"
            )),
            want
        );
        assert_eq!(
            parse_store_input(&format!(
                " https://chrome.google.com/webstore/detail/{PROTON_ID}?hl=en "
            )),
            want
        );
        assert_eq!(
            parse_store_input(&format!("https://example.com/{PROTON_ID}")),
            None
        );
        assert_eq!(parse_store_input("proton pass"), None);
        assert_eq!(parse_store_input("ghmbeldphafepmbegfdlkpapadhbakdz"), None);
    }

    #[test]
    fn parse_crx_picks_the_key_matching_the_signed_id() {
        let google_key = b"not the extension's key".to_vec();
        let archive = zip_of(&[("manifest.json", "{}")]);
        let data = crx(&proton_key(), &[&google_key, &proton_key()], &archive);
        let package = parse_crx(&data).unwrap();
        assert_eq!(package.id, PROTON_ID);
        assert_eq!(package.public_key, proton_key());
        assert_eq!(package.archive, &archive[..]);
    }

    #[test]
    fn parse_crx_rejects_a_key_that_does_not_match() {
        let data = crx(&proton_key(), &[b"some other key"], &zip_of(&[]));
        assert!(parse_crx(&data).is_err());
        assert!(parse_crx(b"PK\x03\x04 a plain zip").is_err());
        assert!(parse_crx(b"Cr24\x03\0\0\0\xff\0\0\0").is_err());
    }

    #[test]
    fn install_unpacks_and_writes_the_key() {
        let dir = temp_dir("install");
        let store = ExtensionStore::load(dir.clone());
        let archive = zip_of(&[
            (
                "manifest.json",
                r#"{"name":"__MSG_appName__","version":"1.2.3","default_locale":"en"}"#,
            ),
            (
                "_locales/en/messages.json",
                r#"{"APPNAME":{"message":"Proton Pass"}}"#,
            ),
            ("popup/popup.html", "<p>hi</p>"),
        ]);
        let ext = store
            .install_crx(PROTON_ID, &crx(&proton_key(), &[&proton_key()], &archive))
            .unwrap();
        assert_eq!(ext.name, "Proton Pass");
        assert_eq!(ext.version, "1.2.3");
        assert!(ext.enabled);

        let folder = dir.join(PROTON_ID);
        assert!(folder.join("popup/popup.html").exists());
        let manifest: Value =
            serde_json::from_str(&fs::read_to_string(folder.join("manifest.json")).unwrap())
                .unwrap();
        assert_eq!(manifest["key"], PROTON_KEY);

        // The list survives a reload; turning off and removing stick.
        store.set_enabled(PROTON_ID, false).unwrap();
        assert!(!ExtensionStore::load(dir.clone()).list()[0].enabled);
        store.remove(PROTON_ID);
        assert!(ExtensionStore::load(dir.clone()).list().is_empty());
        assert!(!folder.exists());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn install_rejects_a_package_for_another_id() {
        let dir = temp_dir("other-id");
        let store = ExtensionStore::load(dir.clone());
        let data = crx(
            &proton_key(),
            &[&proton_key()],
            &zip_of(&[("manifest.json", "{}")]),
        );
        assert!(
            store
                .install_crx("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", &data)
                .is_err()
        );
        assert!(store.list().is_empty());
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn unpack_refuses_paths_outside_the_folder() {
        let dir = temp_dir("escape");
        let archive = zip_of(&[("../escaped.txt", "x")]);
        assert!(unpack(&archive, &dir).is_err());
        assert!(!dir.parent().unwrap().join("escaped.txt").exists());
        let _ = fs::remove_dir_all(dir);
    }

    fn keys(ctrl: bool, alt: bool, shift: bool, key: u32) -> Keys {
        Keys {
            ctrl,
            alt,
            shift,
            key,
        }
    }

    #[test]
    fn reads_the_offered_version() {
        let ok = r#"<?xml version="1.0"?><gupdate><app appid="x" status="ok"><updatecheck codebase="https://a/b.crx" status="ok" version="1.46.0"/></app></gupdate>"#;
        assert_eq!(offered_version(ok).as_deref(), Some("1.46.0"));
        let none = r#"<gupdate><app status="ok"><updatecheck _esbAllowlist="true" status="noupdate"/></app></gupdate>"#;
        assert_eq!(offered_version(none), None);
        assert_eq!(offered_version("<html>error</html>"), None);
        assert_eq!(offered_version(""), None);
    }

    #[test]
    fn compares_versions() {
        assert!(newer("1.46.0", "1.45.0"));
        assert!(newer("1.10.0", "1.9.2"));
        assert!(newer("2", "1.99.99"));
        assert!(newer("1.0.1", "1.0"));
        assert!(!newer("1.45.0", "1.45.0"));
        assert!(!newer("1.0", "1.0.0"));
        assert!(!newer("1.9", "1.10"));
    }

    #[test]
    fn parses_shortcuts() {
        assert_eq!(
            parse_keys("Ctrl+Shift+X"),
            Some(keys(true, false, true, 0x58))
        );
        assert_eq!(
            parse_keys("Alt+Shift+P"),
            Some(keys(false, true, true, 0x50))
        );
        assert_eq!(parse_keys("Ctrl+F5"), Some(keys(true, false, false, 0x74)));
        assert_eq!(
            parse_keys("Ctrl+Comma"),
            Some(keys(true, false, false, 0xBC))
        );
        assert_eq!(parse_keys("Alt+7"), Some(keys(false, true, false, 0x37)));
        // Ctrl or Alt is required, and Mac-only keys don't apply.
        assert_eq!(parse_keys("Shift+X"), None);
        assert_eq!(parse_keys("X"), None);
        assert_eq!(parse_keys("Command+Shift+X"), None);
        assert_eq!(parse_keys("Ctrl+F13"), None);
        assert_eq!(parse_keys("Ctrl+Tab"), None);
    }

    #[test]
    fn finds_the_popup_shortcut() {
        let v3 = serde_json::json!({ "commands": {
            "_execute_action": { "suggested_key": { "default": "Ctrl+Shift+X" } },
            "other": { "suggested_key": { "default": "Ctrl+Shift+L" } }
        }});
        assert_eq!(popup_shortcut(&v3), Some(keys(true, false, true, 0x58)));
        let windows = serde_json::json!({ "commands": { "_execute_browser_action": {
            "suggested_key": { "default": "Ctrl+Shift+Y", "windows": "Alt+Shift+Y" }
        }}});
        assert_eq!(
            popup_shortcut(&windows),
            Some(keys(false, true, true, 0x59))
        );
        let none = serde_json::json!({ "commands": { "other": {
            "suggested_key": { "default": "Ctrl+Shift+L" }
        }}});
        assert_eq!(popup_shortcut(&none), None);
    }

    #[test]
    fn finds_the_popup_page() {
        let v3 = serde_json::json!({ "action": { "default_popup": "/popup.html" } });
        assert_eq!(popup_page(&v3).as_deref(), Some("popup.html"));
        let v2 = serde_json::json!({ "browser_action": { "default_popup": "ui/popup.html" } });
        assert_eq!(popup_page(&v2).as_deref(), Some("ui/popup.html"));
        let none = serde_json::json!({ "action": { "default_title": "x" } });
        assert_eq!(popup_page(&none), None);
        let empty = serde_json::json!({ "action": { "default_popup": "" } });
        assert_eq!(popup_page(&empty), None);
        let escaping = serde_json::json!({ "action": { "default_popup": "../x.html" } });
        assert_eq!(popup_page(&escaping), None);
    }

    #[test]
    fn picks_the_icon_closest_to_the_size() {
        let manifest: Value = serde_json::from_str(
            r#"{"icons":{"16":"i16.png","48":"i48.png","128":"i128.png"},
                "action":{"default_icon":{"32":"a32.png"}}}"#,
        )
        .unwrap();
        assert_eq!(pick_icon(&manifest, 32).as_deref(), Some("a32.png"));
        assert_eq!(pick_icon(&manifest, 40).as_deref(), Some("i48.png"));
        assert_eq!(pick_icon(&manifest, 256).as_deref(), Some("i128.png"));

        let only_button: Value =
            serde_json::from_str(r#"{"action":{"default_icon":"button.svg"}}"#).unwrap();
        assert_eq!(pick_icon(&only_button, 32).as_deref(), Some("button.svg"));
        let climbing: Value =
            serde_json::from_str(r#"{"icons":{"48":"../../secret.png"}}"#).unwrap();
        assert_eq!(pick_icon(&climbing, 32), None);
        assert_eq!(pick_icon(&serde_json::json!({}), 32), None);
    }

    #[test]
    fn localized_names() {
        let messages: Value =
            serde_json::from_str(r#"{"appName":{"message":"Bitwarden"}}"#).unwrap();
        assert_eq!(localized("__MSG_appName__", Some(&messages)), "Bitwarden");
        assert_eq!(localized("__MSG_APPNAME__", Some(&messages)), "Bitwarden");
        assert_eq!(
            localized("__MSG_missing__", Some(&messages)),
            "__MSG_missing__"
        );
        assert_eq!(localized("Plain name", None), "Plain name");
    }
}
