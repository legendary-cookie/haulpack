use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use flate2::read::ZlibDecoder;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const SHA256_CACHE_VERSION: u32 = 3;

#[cfg(any(unix, test))]
pub fn is_valid_unix_ctime(secs: i64, nanos: i64) -> bool {
    secs > 0 && (0..1_000_000_000).contains(&nanos)
}

pub fn is_valid_sha256_fingerprint(s: &str) -> bool {
    let trimmed = s.trim();
    let Some(hex) = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
    else {
        return false;
    };
    hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn is_symlink_or_reparse_meta(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        meta.file_type().is_symlink()
            || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct FileIdentity {
    pub is_dir: bool,
    pub mtime_secs: u64,
    pub mtime_nanos: u32,
    pub size_bytes: u64,
    pub file_count: u64,
    pub paths_hash: u64,
    pub dir_identity_hash: u64,
    pub volume_or_dev: u64,
    pub file_id_or_ino: u64,
    pub change_time_hi: i64,
    pub change_time_lo: i64,
    pub raw_write_time: u64,
    pub identity_certain: bool,
}

impl FileIdentity {
    /// Returns true if this file/directory identity is safe to persist into or trust from the
    /// long-lived SHA-256 cache without re-hashing.
    ///
    /// On Unix (Linux ext4/btrfs/tmpfs), inode `ctime` is stamped from the coarse kernel timer
    /// (`CLOCK_REALTIME_COARSE`, ~1-10 ms ticks). Two writes inside the same tick with identical
    /// size and restored `mtime` can produce an identical `FileIdentity` ("racy-git" problem).
    /// Keeping entries with `ctime` younger than 25 ms ephemeral prevents false cache hits while
    /// preserving deterministic, time-independent `FileIdentity` equality.
    pub fn is_cacheable_now(&self) -> bool {
        if !self.identity_certain {
            return false;
        }
        #[cfg(unix)]
        {
            if !is_valid_unix_ctime(self.change_time_hi, self.change_time_lo) {
                return false;
            }
            let ctime_dur =
                std::time::Duration::new(self.change_time_hi as u64, self.change_time_lo as u32);
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .and_then(|now| now.checked_sub(ctime_dur))
                .map(|age| age >= std::time::Duration::from_millis(25))
                .unwrap_or(false)
        }
        #[cfg(not(unix))]
        {
            true
        }
    }
}

#[derive(Debug, Clone)]
pub enum DiskProbe {
    Present(FileIdentity),
    Missing,
    Unreadable(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedSha256 {
    pub identity: FileIdentity,
    pub hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Sha256CacheEnvelope {
    version: u32,
    entries: HashMap<String, CachedSha256>,
}

#[cfg(windows)]
fn windows_handle_identity(file: &File) -> Option<(u64, u64, u64, i64, i64, u64, bool)> {
    use std::ffi::c_void;
    use std::mem::{size_of, zeroed};
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[repr(C)]
    struct ByHandleFileInformation {
        file_attributes: u32,
        creation_time: FileTime,
        last_access_time: FileTime,
        last_write_time: FileTime,
        volume_serial_number: u32,
        file_size_high: u32,
        file_size_low: u32,
        number_of_links: u32,
        file_index_high: u32,
        file_index_low: u32,
    }

    #[repr(C)]
    struct FileBasicInfo {
        creation_time: i64,
        last_access_time: i64,
        last_write_time: i64,
        change_time: i64,
        file_attributes: u32,
        _padding: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(
            h_file: *mut c_void,
            lp_file_information: *mut ByHandleFileInformation,
        ) -> i32;
        fn GetFileInformationByHandleEx(
            h_file: *mut c_void,
            file_information_class: i32,
            lp_file_information: *mut c_void,
            dw_buffer_size: u32,
        ) -> i32;
    }

    let handle = file.as_raw_handle();
    let mut bh: ByHandleFileInformation = unsafe { zeroed() };
    let bh_ok = unsafe { GetFileInformationByHandle(handle, &mut bh) } != 0;
    if !bh_ok {
        return None;
    }
    let volume = bh.volume_serial_number as u64;
    let file_id = ((bh.file_index_high as u64) << 32) | (bh.file_index_low as u64);
    let size = ((bh.file_size_high as u64) << 32) | (bh.file_size_low as u64);
    let bh_write = ((bh.last_write_time.high as u64) << 32) | (bh.last_write_time.low as u64);
    let bh_create = (((bh.creation_time.high as u64) << 32) | (bh.creation_time.low as u64)) as i64;

    let mut basic: FileBasicInfo = unsafe { zeroed() };
    const FILE_BASIC_INFO_CLASS: i32 = 0;
    let basic_ok = unsafe {
        GetFileInformationByHandleEx(
            handle,
            FILE_BASIC_INFO_CLASS,
            (&mut basic as *mut FileBasicInfo).cast::<c_void>(),
            size_of::<FileBasicInfo>() as u32,
        )
    } != 0;

    let (change_time, create_time, raw_write, certain) = if basic_ok {
        let rw = if basic.last_write_time > 0 {
            basic.last_write_time as u64
        } else {
            bh_write
        };
        let certain = volume != 0 && file_id != 0 && basic.change_time > 0 && rw > 0;
        (basic.change_time, basic.creation_time, rw, certain)
    } else {
        (0, bh_create, bh_write, false)
    };

    Some((
        volume,
        file_id,
        size,
        change_time,
        create_time,
        raw_write,
        certain,
    ))
}

pub fn probe_file_identity(path: &Path) -> DiskProbe {
    let link_meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return DiskProbe::Missing,
        Err(e) => return DiskProbe::Unreadable(e.to_string()),
    };
    if is_symlink_or_reparse_meta(&link_meta) {
        return DiskProbe::Unreadable("Mod archive is a symlink or reparse point".into());
    }
    if !link_meta.file_type().is_file() {
        return DiskProbe::Missing;
    }

    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return DiskProbe::Missing,
        Err(e) => return DiskProbe::Unreadable(e.to_string()),
    };

    let handle_meta = match file.metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return DiskProbe::Missing,
        Err(e) => return DiskProbe::Unreadable(e.to_string()),
    };
    if is_symlink_or_reparse_meta(&handle_meta) || !handle_meta.is_file() {
        return DiskProbe::Unreadable("Opened mod archive handle is not a regular file".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if handle_meta.dev() != link_meta.dev() || handle_meta.ino() != link_meta.ino() {
            return DiskProbe::Unreadable("Mod archive path changed during open".into());
        }
    }
    if let Ok(post_link) = std::fs::symlink_metadata(path) {
        if is_symlink_or_reparse_meta(&post_link) || !post_link.file_type().is_file() {
            return DiskProbe::Unreadable("Mod archive became a symlink or non-file".into());
        }
    }

    let (mtime_secs, mtime_nanos, mtime_ok) = handle_meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos(), true))
        .unwrap_or((0, 0, false));

    #[cfg(windows)]
    {
        if let Some((vol, fid, sz, change_hi, create_lo, raw_write, win_certain)) =
            windows_handle_identity(&file)
        {
            return DiskProbe::Present(FileIdentity {
                is_dir: false,
                mtime_secs,
                mtime_nanos,
                size_bytes: sz,
                file_count: 1,
                paths_hash: 0,
                dir_identity_hash: 0,
                volume_or_dev: vol,
                file_id_or_ino: fid,
                change_time_hi: change_hi,
                change_time_lo: create_lo,
                raw_write_time: raw_write,
                identity_certain: mtime_ok && win_certain,
            });
        }
        use std::os::windows::fs::MetadataExt;
        DiskProbe::Present(FileIdentity {
            is_dir: false,
            mtime_secs,
            mtime_nanos,
            size_bytes: handle_meta.len(),
            file_count: 1,
            paths_hash: 0,
            dir_identity_hash: 0,
            volume_or_dev: 0,
            file_id_or_ino: 0,
            change_time_hi: 0,
            change_time_lo: handle_meta.creation_time() as i64,
            raw_write_time: handle_meta.last_write_time(),
            identity_certain: false,
        })
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let dev = handle_meta.dev();
        let ino = handle_meta.ino();
        let ctime_s = handle_meta.ctime();
        let ctime_ns = handle_meta.ctime_nsec();
        DiskProbe::Present(FileIdentity {
            is_dir: false,
            mtime_secs,
            mtime_nanos,
            size_bytes: handle_meta.len(),
            file_count: 1,
            paths_hash: 0,
            dir_identity_hash: 0,
            volume_or_dev: dev,
            file_id_or_ino: ino,
            change_time_hi: ctime_s,
            change_time_lo: ctime_ns,
            raw_write_time: 0,
            identity_certain: mtime_ok
                && dev != 0
                && ino != 0
                && is_valid_unix_ctime(ctime_s, ctime_ns),
        })
    }

    #[cfg(not(any(windows, unix)))]
    {
        DiskProbe::Present(FileIdentity {
            is_dir: false,
            mtime_secs,
            mtime_nanos,
            size_bytes: handle_meta.len(),
            file_count: 1,
            paths_hash: 0,
            dir_identity_hash: 0,
            volume_or_dev: 0,
            file_id_or_ino: 0,
            change_time_hi: 0,
            change_time_lo: 0,
            raw_write_time: 0,
            identity_certain: false,
        })
    }
}

pub fn load_sha256_cache(data_dir: &Path) -> HashMap<String, CachedSha256> {
    let path = data_dir.join("sha256_cache.json");
    let Ok(txt) = std::fs::read_to_string(&path) else {
        return HashMap::new();
    };
    match serde_json::from_str::<Sha256CacheEnvelope>(&txt) {
        Ok(env) if env.version == SHA256_CACHE_VERSION => env
            .entries
            .into_iter()
            .filter(|(_, v)| v.identity.identity_certain && is_valid_sha256_fingerprint(&v.hash))
            .collect(),
        _ => {
            // Migrate/invalidate legacy v1 or corrupted cache entries immediately on disk
            let _ = save_sha256_cache(data_dir, &HashMap::new());
            HashMap::new()
        }
    }
}

pub fn save_sha256_cache(
    data_dir: &Path,
    cache: &HashMap<String, CachedSha256>,
) -> Result<(), String> {
    let path = data_dir.join("sha256_cache.json");
    let filtered: HashMap<String, CachedSha256> = cache
        .iter()
        .filter(|(_, v)| v.identity.identity_certain && is_valid_sha256_fingerprint(&v.hash))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let env = Sha256CacheEnvelope {
        version: SHA256_CACHE_VERSION,
        entries: filtered,
    };
    let json = serde_json::to_string_pretty(&env).map_err(|e| e.to_string())?;
    let tmp = path.with_extension(format!("{}.tmp", Uuid::new_v4()));
    std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })?;
    Ok(())
}

// Google CityHash64 v1.0.3 (exact version used by SCS Prism3D HashFS v1 and v2)
const K0: u64 = 0xc3a5c85c97cb3127;
const K1: u64 = 0xb492b66fbe98f273;
const K2: u64 = 0x9ae16a3b2f90404f;
const K3: u64 = 0xc949d7c7509e6557;
const KMUL: u64 = 0x9ddfea08eb382d69;

#[inline]
fn fetch64(s: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(s[off..off + 8].try_into().unwrap())
}

#[inline]
fn fetch32(s: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(s[off..off + 4].try_into().unwrap())
}

#[inline]
fn shift_mix(val: u64) -> u64 {
    val ^ (val >> 47)
}

#[inline]
fn hash_len_16(u: u64, v: u64) -> u64 {
    let mut a = (u ^ v).wrapping_mul(KMUL);
    a ^= a >> 47;
    let mut b = (v ^ a).wrapping_mul(KMUL);
    b ^= b >> 47;
    b = b.wrapping_mul(KMUL);
    b
}

fn hash_len_0_to_16(s: &[u8]) -> u64 {
    let len = s.len();
    if len > 8 {
        let a = fetch64(s, 0);
        let b = fetch64(s, len - 8);
        return hash_len_16(a, b.wrapping_add(len as u64).rotate_right(len as u32)) ^ b;
    }
    if len >= 4 {
        let a = fetch32(s, 0) as u64;
        return hash_len_16(
            (len as u64).wrapping_add(a << 3),
            fetch32(s, len - 4) as u64,
        );
    }
    if len > 0 {
        let a = s[0] as u32;
        let b = s[len >> 1] as u32;
        let c = s[len - 1] as u32;
        let y = a.wrapping_add(b << 8);
        let z = (len as u32).wrapping_add(c << 2);
        return shift_mix((y as u64).wrapping_mul(K2) ^ (z as u64).wrapping_mul(K3))
            .wrapping_mul(K2);
    }
    K2
}

fn hash_len_17_to_32(s: &[u8]) -> u64 {
    let len = s.len();
    let a = fetch64(s, 0).wrapping_mul(K1);
    let b = fetch64(s, 8);
    let c = fetch64(s, len - 8).wrapping_mul(K2);
    let d = fetch64(s, len - 16).wrapping_mul(K0);
    hash_len_16(
        a.wrapping_sub(b)
            .rotate_right(43)
            .wrapping_add(c.rotate_right(30))
            .wrapping_add(d),
        a.wrapping_add(b ^ K3)
            .rotate_right(20)
            .wrapping_sub(c)
            .wrapping_add(len as u64),
    )
}

fn hash_len_33_to_64(s: &[u8]) -> u64 {
    let len = s.len();
    let mut z = fetch64(s, 24);
    let mut a = fetch64(s, 0).wrapping_add(
        (len as u64)
            .wrapping_add(fetch64(s, len - 16))
            .wrapping_mul(K0),
    );
    let mut b = a.wrapping_add(z).rotate_right(52);
    let mut c = a.rotate_right(37);
    a = a.wrapping_add(fetch64(s, 8));
    c = c.wrapping_add(a.rotate_right(7));
    a = a.wrapping_add(fetch64(s, 16));
    let vf = a.wrapping_add(z);
    let vs = b.wrapping_add(a.rotate_right(31)).wrapping_add(c);
    a = fetch64(s, 16).wrapping_add(fetch64(s, len - 32));
    z = fetch64(s, len - 8);
    b = a.wrapping_add(z).rotate_right(52);
    c = a.rotate_right(37);
    a = a.wrapping_add(fetch64(s, len - 24));
    c = c.wrapping_add(a.rotate_right(7));
    a = a.wrapping_add(fetch64(s, len - 16));
    let wf = a.wrapping_add(z);
    let ws = b.wrapping_add(a.rotate_right(31)).wrapping_add(c);
    let r = shift_mix(
        vf.wrapping_add(ws)
            .wrapping_mul(K2)
            .wrapping_add(wf.wrapping_add(vs).wrapping_mul(K0)),
    );
    shift_mix(r.wrapping_mul(K0).wrapping_add(vs)).wrapping_mul(K2)
}

fn weak_hash_len_32_with_seeds(
    w: u64,
    x: u64,
    y: u64,
    z: u64,
    mut a: u64,
    mut b: u64,
) -> (u64, u64) {
    a = a.wrapping_add(w);
    b = (b.wrapping_add(a).wrapping_add(z)).rotate_right(21);
    let c = a;
    a = a.wrapping_add(x);
    a = a.wrapping_add(y);
    b = b.wrapping_add(a.rotate_right(44));
    (a.wrapping_add(z), b.wrapping_add(c))
}

fn weak_hash_len_32_with_seeds_slice(s: &[u8], off: usize, a: u64, b: u64) -> (u64, u64) {
    weak_hash_len_32_with_seeds(
        fetch64(s, off),
        fetch64(s, off + 8),
        fetch64(s, off + 16),
        fetch64(s, off + 24),
        a,
        b,
    )
}

pub fn cityhash64(s: &[u8]) -> u64 {
    let len = s.len();
    if len <= 32 {
        if len <= 16 {
            return hash_len_0_to_16(s);
        }
        return hash_len_17_to_32(s);
    } else if len <= 64 {
        return hash_len_33_to_64(s);
    }

    let mut x = fetch64(s, len - 40);
    let mut y = fetch64(s, len - 16).wrapping_add(fetch64(s, len - 56));
    let mut z = hash_len_16(
        fetch64(s, len - 48).wrapping_add(len as u64),
        fetch64(s, len - 24),
    );
    let mut v = weak_hash_len_32_with_seeds_slice(s, len - 64, len as u64, z);
    let mut w = weak_hash_len_32_with_seeds_slice(s, len - 32, y.wrapping_add(K1), x);
    x = x.wrapping_mul(K1).wrapping_add(fetch64(s, 0));

    let mut pos = 0;
    let mut rem = (len - 1) & !63;
    while rem > 0 {
        x = (x
            .wrapping_add(y)
            .wrapping_add(v.0)
            .wrapping_add(fetch64(s, pos + 8)))
        .rotate_right(37)
        .wrapping_mul(K1);
        y = (y.wrapping_add(v.1).wrapping_add(fetch64(s, pos + 48)))
            .rotate_right(42)
            .wrapping_mul(K1);
        x ^= w.1;
        y = y.wrapping_add(v.0).wrapping_add(fetch64(s, pos + 40));
        z = z.wrapping_add(w.0).rotate_right(33).wrapping_mul(K1);
        v = weak_hash_len_32_with_seeds_slice(s, pos, v.1.wrapping_mul(K1), x.wrapping_add(w.0));
        w = weak_hash_len_32_with_seeds_slice(
            s,
            pos + 32,
            z.wrapping_add(w.1),
            y.wrapping_add(fetch64(s, pos + 16)),
        );
        std::mem::swap(&mut z, &mut x);
        pos += 64;
        rem -= 64;
    }

    hash_len_16(
        hash_len_16(v.0, w.0)
            .wrapping_add(shift_mix(y).wrapping_mul(K1))
            .wrapping_add(z),
        hash_len_16(v.1, w.1).wrapping_add(x),
    )
}

pub fn hash_path_with_salt(path: &str, salt: u16) -> u64 {
    if salt == 0 {
        cityhash64(path.as_bytes())
    } else {
        let salted = format!("{salt}{path}");
        cityhash64(salted.as_bytes())
    }
}

pub fn compute_file_fingerprint(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let mut buf = Vec::with_capacity(131_080);
    buf.extend_from_slice(&len.to_le_bytes());

    let head_len = (len as usize).min(65_536);
    let mut head = vec![0u8; head_len];
    file.read_exact(&mut head).ok()?;
    buf.extend_from_slice(&head);

    if len > 65_536 {
        let tail_len = ((len - 65_536) as usize).min(65_536);
        file.seek(SeekFrom::End(-(tail_len as i64))).ok()?;
        let mut tail = vec![0u8; tail_len];
        file.read_exact(&mut tail).ok()?;
        buf.extend_from_slice(&tail);
    }

    let h = cityhash64(&buf);
    Some(format!("q1:{h:016x}"))
}

pub fn compute_dir_fingerprint(internal_paths: &[String], size_bytes: u64) -> String {
    let mut sorted: Vec<&str> = internal_paths.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    let mut buf = Vec::with_capacity(sorted.len() * 24 + 16);
    buf.extend_from_slice(&size_bytes.to_le_bytes());
    buf.extend_from_slice(&(sorted.len() as u64).to_le_bytes());
    for p in sorted {
        buf.extend_from_slice(p.as_bytes());
        buf.push(0);
    }
    let h = cityhash64(&buf);
    format!("q1:{h:016x}")
}

fn format_sha256_hex(digest: &[u8]) -> String {
    let mut s = String::with_capacity(7 + digest.len() * 2);
    s.push_str("sha256:");
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// Streaming full-file SHA-256 hash returning structured I/O errors so callers
/// can distinguish missing files from unreadable/locked files.
pub fn compute_full_file_fingerprint_checked(path: &Path) -> Result<String, io::Error> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format_sha256_hex(&hasher.finalize()))
}

/// Streaming full-file SHA-256 hash for cryptographically verified Convoy fingerprints.
#[allow(dead_code)]
pub fn compute_full_file_fingerprint(path: &Path) -> Option<String> {
    compute_full_file_fingerprint_checked(path).ok()
}

/// Uncapped recursive directory listing returning sorted relative paths using `/`.
/// Fails closed if any directory, symlink/reparse point, or entry cannot be read safely.
pub fn walk_dir_all_sorted_checked(dir_path: &Path) -> Result<Vec<String>, io::Error> {
    let root_meta = std::fs::symlink_metadata(dir_path)?;
    if is_symlink_or_reparse_meta(&root_meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Refusing to hash symlink/reparse directory",
        ));
    }
    let mut results = Vec::new();
    let mut stack = vec![String::new()];
    while let Some(rel) = stack.pop() {
        let abs = if rel.is_empty() {
            dir_path.to_path_buf()
        } else {
            dir_path.join(&rel)
        };
        let entries = std::fs::read_dir(&abs)?;
        for ent_res in entries {
            let ent = ent_res?;
            let path = ent.path();
            let meta = std::fs::symlink_metadata(&path)?;
            if is_symlink_or_reparse_meta(&meta) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "Symlink or reparse point inside mod directory: {}",
                        path.display()
                    ),
                ));
            }
            let name = ent.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            if meta.file_type().is_dir() {
                stack.push(child_rel);
            } else if meta.file_type().is_file() {
                results.push(child_rel);
            }
        }
    }
    results.sort_unstable();
    Ok(results)
}

#[allow(dead_code)]
pub fn walk_dir_all_sorted(dir_path: &Path) -> Vec<String> {
    walk_dir_all_sorted_checked(dir_path).unwrap_or_default()
}

/// Streaming full-directory SHA-256 hash over ALL sorted relative paths and full file contents.
/// Fails closed if any directory or file cannot be opened or read.
pub fn compute_full_dir_fingerprint_checked(dir_path: &Path) -> Result<String, io::Error> {
    let sorted = walk_dir_all_sorted_checked(dir_path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 65_536];
    for rel in sorted {
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        let full = dir_path.join(&rel);
        let mut f = File::open(&full)?;
        let len = f.metadata()?.len();
        hasher.update(len.to_le_bytes());
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
    }
    Ok(format_sha256_hex(&hasher.finalize()))
}

#[allow(dead_code)]
pub fn compute_full_dir_fingerprint(dir_path: &Path) -> Option<String> {
    compute_full_dir_fingerprint_checked(dir_path).ok()
}

#[derive(Debug, Clone)]
struct HashFsEntry {
    offset: u64,
    csize: u64,
    usize_bytes: u64,
    is_dir: bool,
    compressed: bool,
}

pub struct HashFsArchive {
    file: File,
    file_len: u64,
    version: u16,
    salt: u16,
    entries: HashMap<u64, HashFsEntry>,
}

const MAX_TABLE_BYTES: u64 = 64 * 1024 * 1024;

impl HashFsArchive {
    pub fn open(path: &Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| e.to_string())?;
        let file_len = file.metadata().map_err(|e| e.to_string())?.len();
        if file_len < 32 {
            return Err("HashFS file too small".into());
        }

        let mut hdr = [0u8; 44];
        let to_read = (file_len as usize).min(44);
        file.read_exact(&mut hdr[..to_read])
            .map_err(|e| e.to_string())?;
        if &hdr[0..4] != b"SCS#" {
            return Err("Not an SCS# HashFS archive".into());
        }
        let version = u16::from_le_bytes([hdr[4], hdr[5]]);
        let salt = u16::from_le_bytes([hdr[6], hdr[7]]);
        if &hdr[8..12] != b"CITY" {
            return Err("Unsupported HashFS hash method".into());
        }

        let mut entries = HashMap::new();

        match version {
            1 => {
                let entry_count = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as usize;
                let start_u64 = u64::from_le_bytes(hdr[16..24].try_into().unwrap());
                let start_u32 = u32::from_le_bytes(hdr[16..20].try_into().unwrap()) as u64;
                let table_bytes = (entry_count as u64).saturating_mul(32);
                let start_offset = if table_bytes > MAX_TABLE_BYTES {
                    return Err("HashFS v1 entry table out of bounds".into());
                } else if start_u64.saturating_add(table_bytes) <= file_len {
                    start_u64
                } else if start_u32.saturating_add(table_bytes) <= file_len {
                    start_u32
                } else {
                    return Err("HashFS v1 entry table out of bounds".into());
                };
                file.seek(SeekFrom::Start(start_offset))
                    .map_err(|e| e.to_string())?;
                let mut raw = vec![0u8; table_bytes as usize];
                file.read_exact(&mut raw).map_err(|e| e.to_string())?;

                entries.reserve(entry_count);
                for i in 0..entry_count {
                    let b = &raw[i * 32..(i + 1) * 32];
                    let hash = u64::from_le_bytes(b[0..8].try_into().unwrap());
                    let offset = u64::from_le_bytes(b[8..16].try_into().unwrap());
                    let flags = u32::from_le_bytes(b[16..20].try_into().unwrap());
                    let usize_bytes = u32::from_le_bytes(b[24..28].try_into().unwrap()) as u64;
                    let csize = u32::from_le_bytes(b[28..32].try_into().unwrap()) as u64;
                    entries.insert(
                        hash,
                        HashFsEntry {
                            offset,
                            csize,
                            usize_bytes,
                            is_dir: (flags & 1) != 0,
                            compressed: (flags & 2) != 0,
                        },
                    );
                }
            }
            2 => {
                if to_read < 44 {
                    return Err("HashFS v2 header truncated".into());
                }
                let entry_count = u32::from_le_bytes(hdr[12..16].try_into().unwrap()) as usize;
                let entry_table_size = u32::from_le_bytes(hdr[16..20].try_into().unwrap()) as u64;
                let _meta_count = u32::from_le_bytes(hdr[20..24].try_into().unwrap()) as usize;
                let meta_table_size = u32::from_le_bytes(hdr[24..28].try_into().unwrap()) as u64;
                let entry_table_start = u64::from_le_bytes(hdr[28..36].try_into().unwrap());
                let meta_table_start = u64::from_le_bytes(hdr[36..44].try_into().unwrap());

                if entry_table_size > MAX_TABLE_BYTES
                    || meta_table_size > MAX_TABLE_BYTES
                    || entry_table_start
                        .checked_add(entry_table_size)
                        .is_none_or(|end| end > file_len)
                    || meta_table_start
                        .checked_add(meta_table_size)
                        .is_none_or(|end| end > file_len)
                {
                    return Err("HashFS v2 tables out of bounds".into());
                }

                file.seek(SeekFrom::Start(entry_table_start))
                    .map_err(|e| e.to_string())?;
                let mut et_comp = vec![0u8; entry_table_size as usize];
                file.read_exact(&mut et_comp).map_err(|e| e.to_string())?;
                let mut et_raw = Vec::new();
                ZlibDecoder::new(&et_comp[..])
                    .take(MAX_TABLE_BYTES + 1)
                    .read_to_end(&mut et_raw)
                    .map_err(|e| format!("HashFS v2 entry table zlib error: {e}"))?;
                let expected_et_len = entry_count
                    .checked_mul(16)
                    .ok_or_else(|| "HashFS v2 entry count overflow".to_string())?;
                if et_raw.len() as u64 > MAX_TABLE_BYTES
                    || et_raw.len() < expected_et_len
                    || entry_count > et_raw.len() / 16
                {
                    return Err("HashFS v2 entry table invalid size".into());
                }

                file.seek(SeekFrom::Start(meta_table_start))
                    .map_err(|e| e.to_string())?;
                let mut mt_comp = vec![0u8; meta_table_size as usize];
                file.read_exact(&mut mt_comp).map_err(|e| e.to_string())?;
                let mut mt_raw = Vec::new();
                ZlibDecoder::new(&mt_comp[..])
                    .take(MAX_TABLE_BYTES + 1)
                    .read_to_end(&mut mt_raw)
                    .map_err(|e| format!("HashFS v2 meta table zlib error: {e}"))?;
                if mt_raw.len() as u64 > MAX_TABLE_BYTES {
                    return Err("HashFS v2 meta table too large".into());
                }

                let meta_words: Vec<u32> = mt_raw
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| u32::from_le_bytes(*c))
                    .collect();

                entries
                    .try_reserve(entry_count)
                    .map_err(|e| format!("HashFS v2 entry allocation failed: {e}"))?;
                for i in 0..entry_count {
                    let start = i
                        .checked_mul(16)
                        .ok_or_else(|| "HashFS v2 entry offset overflow".to_string())?;
                    let end = start
                        .checked_add(16)
                        .ok_or_else(|| "HashFS v2 entry offset overflow".to_string())?;
                    let b = &et_raw[start..end];
                    let hash = u64::from_le_bytes(b[0..8].try_into().unwrap());
                    let meta_idx = u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize;
                    let meta_count = b[12] as usize;
                    let flags = b[14];
                    if meta_count == 0 {
                        continue;
                    }

                    // Walk the metadata chain for this entry.
                    // Raw top byte (w0 >> 24):
                    //   0x80 = plain file payload (5 words)
                    //   0x81 = directory payload (5 words)
                    //   0x01 = image/texture metadata (4 words, NOT a directory!)
                    let mut cursor = meta_idx;
                    let mut chosen: Option<(u8, u32, u32, u32)> = None;
                    for _ in 0..meta_count {
                        if cursor >= meta_words.len() {
                            break;
                        }
                        let w0 = meta_words[cursor];
                        let raw_type = (w0 >> 24) as u8;
                        match raw_type {
                            0x01 => {
                                // Image/texture metadata block (4 u32 words) - skip to payload block
                                cursor = match cursor.checked_add(4) {
                                    Some(next) => next,
                                    None => break,
                                };
                            }
                            0x80 | 0x81 => {
                                let Some(payload_end) = cursor.checked_add(5) else {
                                    break;
                                };
                                if payload_end > meta_words.len() {
                                    break;
                                }
                                let w1 = meta_words[cursor + 1];
                                let w2 = meta_words[cursor + 2];
                                let w4 = meta_words[cursor + 4];
                                chosen = Some((raw_type, w1, w2, w4));
                                // Prefer directory/plain payload block once found
                                break;
                            }
                            _ => break,
                        }
                    }

                    let Some((raw_type, w1, w2, w4)) = chosen else {
                        continue;
                    };
                    let comp_flags = w1 >> 28;
                    if comp_flags != 0 && comp_flags != 1 {
                        // Reject unknown compression flags instead of returning garbage bytes
                        continue;
                    }
                    let csize = (w1 & 0x0FFF_FFFF) as u64;
                    let usize_bytes = (w2 & 0x0FFF_FFFF) as u64;
                    let offset = (w4 as u64).saturating_mul(16);
                    let is_dir = raw_type == 0x81
                        || ((flags & 1) != 0 && raw_type != 0x80 && raw_type != 0x01);
                    entries.insert(
                        hash,
                        HashFsEntry {
                            offset,
                            csize,
                            usize_bytes,
                            is_dir,
                            compressed: comp_flags == 1,
                        },
                    );
                }
            }
            other => return Err(format!("Unsupported HashFS version: {other}")),
        }

        Ok(Self {
            file,
            file_len,
            version,
            salt,
            entries,
        })
    }

    #[allow(dead_code)]
    pub fn version(&self) -> u16 {
        self.version
    }

    fn read_entry_by_hash(&mut self, hash: u64, max_bytes: usize) -> Option<Vec<u8>> {
        let ent = self.entries.get(&hash)?.clone();
        if ent.csize == 0 {
            return Some(Vec::new());
        }
        if ent.csize > (max_bytes as u64).saturating_mul(4).max(8 * 1024 * 1024) {
            return None;
        }
        if ent.offset.saturating_add(ent.csize) > self.file_len {
            return None;
        }
        self.file.seek(SeekFrom::Start(ent.offset)).ok()?;
        let mut raw = vec![0u8; ent.csize as usize];
        self.file.read_exact(&mut raw).ok()?;

        if ent.compressed {
            let mut out = Vec::with_capacity((ent.usize_bytes as usize).min(max_bytes));
            ZlibDecoder::new(&raw[..])
                .take(max_bytes as u64)
                .read_to_end(&mut out)
                .ok()?;
            Some(out)
        } else {
            raw.truncate(max_bytes);
            Some(raw)
        }
    }

    pub fn read_entry(&mut self, rel_path: &str, max_bytes: usize) -> Option<Vec<u8>> {
        let cleaned = rel_path.replace('\\', "/");
        let cleaned = cleaned.trim_start_matches('/');
        let h = hash_path_with_salt(cleaned, self.salt);
        self.read_entry_by_hash(h, max_bytes)
    }

    pub fn read_file_bytes(&mut self, path: &str, max_bytes: usize) -> Option<Vec<u8>> {
        let cleaned = path.replace('\\', "/");
        let cleaned = cleaned.trim_start_matches('/');
        let h = hash_path_with_salt(cleaned, self.salt);
        if self.entries.get(&h)?.is_dir {
            return None;
        }
        self.read_entry_by_hash(h, max_bytes)
    }

    pub fn entry_uncompressed_size(&self, path: &str) -> Option<u64> {
        let cleaned = path.replace('\\', "/");
        let cleaned = cleaned.trim_start_matches('/');
        let h = hash_path_with_salt(cleaned, self.salt);
        let ent = self.entries.get(&h)?;
        if ent.is_dir {
            return None;
        }
        Some(ent.usize_bytes)
    }

    fn parse_dir_payload(&self, raw: &[u8]) -> Vec<(bool, String)> {
        let mut items = Vec::new();
        if self.version == 1 {
            let text = String::from_utf8_lossy(raw);
            for line in text.lines() {
                let t = line.trim();
                if t.is_empty() {
                    continue;
                }
                if let Some(sub) = t.strip_prefix('*') {
                    items.push((true, sub.to_string()));
                } else {
                    items.push((false, t.to_string()));
                }
            }
        } else if self.version == 2 && raw.len() >= 4 {
            let count = u32::from_le_bytes(raw[0..4].try_into().unwrap()) as usize;
            let Some(lengths_end) = 4usize.checked_add(count) else {
                return items;
            };
            if lengths_end > raw.len() {
                return items;
            }
            let lengths = &raw[4..lengths_end];
            let mut pos = lengths_end;
            for &l in lengths {
                let len = l as usize;
                let Some(next_pos) = pos.checked_add(len) else {
                    break;
                };
                if next_pos > raw.len() {
                    break;
                }
                let name = String::from_utf8_lossy(&raw[pos..next_pos]).into_owned();
                pos = next_pos;
                if let Some(sub) = name.strip_prefix('/') {
                    items.push((true, sub.to_string()));
                } else {
                    items.push((false, name));
                }
            }
        }
        items
    }

    pub fn list_all_paths(&mut self, max_files: usize) -> Vec<String> {
        let mut results = Vec::new();
        let mut queue = VecDeque::new();
        let mut visited_dirs = HashSet::new();

        queue.push_back(String::new());
        visited_dirs.insert(String::new());

        while let Some(dir_path) = queue.pop_front() {
            if results.len() >= max_files {
                break;
            }
            let h = hash_path_with_salt(&dir_path, self.salt);
            let is_dir = self.entries.get(&h).map(|e| e.is_dir).unwrap_or(false);
            if !is_dir {
                continue;
            }
            let Some(payload) = self.read_entry_by_hash(h, 4 * 1024 * 1024) else {
                continue;
            };
            for (child_is_dir, name) in self.parse_dir_payload(&payload) {
                if name.is_empty() || name.contains("..") {
                    continue;
                }
                let full = if dir_path.is_empty() {
                    name
                } else {
                    format!("{dir_path}/{name}")
                };
                if child_is_dir {
                    if visited_dirs.len() < 16000 && visited_dirs.insert(full.clone()) {
                        queue.push_back(full);
                    }
                } else {
                    results.push(full);
                    if results.len() >= max_files {
                        break;
                    }
                }
            }
        }

        results
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::ZlibEncoder;
    use flate2::Compression;
    use std::io::Write;

    fn zlib_compress(data: &[u8]) -> Vec<u8> {
        let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    #[test]
    fn cityhash64_matches_known_scs_root_hash() {
        assert_eq!(cityhash64(b""), 0x9ae16a3b2f90404f);
        assert_ne!(cityhash64(b"manifest.sii"), 0);
        assert_ne!(cityhash64(b"def/vehicle/truck/scania.rjl/data.sii"), 0);
    }

    #[test]
    fn reads_synthetic_hashfs_v1_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let scs_path = tmp.path().join("test_v1.scs");

        let root_payload = b"*def\nmanifest.sii\n";
        let def_payload = b"test.sii\n";
        let manifest_raw = b"SiiNunit { mod_package : .pkg { display_name: \"HashFS v1 Mod\" } }";
        let manifest_comp = zlib_compress(manifest_raw);

        // Layout: 32-byte header + 3 entries (96 bytes) at offset 32, then payloads at offset 128
        let mut buf = vec![0u8; 32 + 96];
        buf[0..4].copy_from_slice(b"SCS#");
        buf[4..6].copy_from_slice(&1u16.to_le_bytes());
        buf[6..8].copy_from_slice(&0u16.to_le_bytes());
        buf[8..12].copy_from_slice(b"CITY");
        buf[12..16].copy_from_slice(&3u32.to_le_bytes());
        buf[16..20].copy_from_slice(&32u32.to_le_bytes());

        let off_root = buf.len() as u64;
        buf.extend_from_slice(root_payload);
        let off_def = buf.len() as u64;
        buf.extend_from_slice(def_payload);
        let off_manifest = buf.len() as u64;
        buf.extend_from_slice(&manifest_comp);

        let rows = [
            (
                cityhash64(b""),
                off_root,
                1u32,
                root_payload.len() as u32,
                root_payload.len() as u32,
            ),
            (
                cityhash64(b"def"),
                off_def,
                1u32,
                def_payload.len() as u32,
                def_payload.len() as u32,
            ),
            (
                cityhash64(b"manifest.sii"),
                off_manifest,
                2u32,
                manifest_raw.len() as u32,
                manifest_comp.len() as u32,
            ),
        ];

        for (i, (h, off, fl, usz, csz)) in rows.iter().enumerate() {
            let base = 32 + i * 32;
            buf[base..base + 8].copy_from_slice(&h.to_le_bytes());
            buf[base + 8..base + 16].copy_from_slice(&off.to_le_bytes());
            buf[base + 16..base + 20].copy_from_slice(&fl.to_le_bytes());
            buf[base + 24..base + 28].copy_from_slice(&usz.to_le_bytes());
            buf[base + 28..base + 32].copy_from_slice(&csz.to_le_bytes());
        }

        std::fs::write(&scs_path, &buf).unwrap();

        let mut arc = HashFsArchive::open(&scs_path).unwrap();
        assert_eq!(arc.version(), 1);
        let paths = arc.list_all_paths(100);
        assert!(paths.contains(&"manifest.sii".to_string()));
        assert!(paths.contains(&"def/test.sii".to_string()));
        let mf = arc.read_entry("manifest.sii", 65536).unwrap();
        assert_eq!(mf, manifest_raw);
    }

    #[test]
    fn reads_synthetic_hashfs_v2_archive() {
        let tmp = tempfile::tempdir().unwrap();
        let scs_path = tmp.path().join("test_v2.scs");

        // Root directory payload: 1 file "manifest.sii"
        let mut root_raw = Vec::new();
        root_raw.extend_from_slice(&1u32.to_le_bytes());
        root_raw.push(12u8);
        root_raw.extend_from_slice(b"manifest.sii");
        let root_comp = zlib_compress(&root_raw);

        let manifest_raw = b"SiiNunit { mod_package : .pkg { author: \"BelkaTest\" } }";
        let manifest_comp = zlib_compress(manifest_raw);

        let mut buf = vec![0u8; 64]; // header padded to 16-byte block
        let root_block = (buf.len() / 16) as u32;
        buf.extend_from_slice(&root_comp);
        while !buf.len().is_multiple_of(16) {
            buf.push(0);
        }
        let mf_block = (buf.len() / 16) as u32;
        buf.extend_from_slice(&manifest_comp);
        while !buf.len().is_multiple_of(16) {
            buf.push(0);
        }

        let mut meta_words: Vec<u32> = Vec::new();
        // Entry 0 (root dir) at meta_idx = 0
        meta_words.extend_from_slice(&[
            0x8100_0001,
            (1u32 << 28) | (root_comp.len() as u32),
            root_raw.len() as u32,
            0,
            root_block,
        ]);
        // Entry 1 (manifest.sii) at meta_idx = 5
        meta_words.extend_from_slice(&[
            0x8000_0002,
            (1u32 << 28) | (manifest_comp.len() as u32),
            manifest_raw.len() as u32,
            0,
            mf_block,
        ]);
        let mt_bytes: Vec<u8> = meta_words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let mt_comp = zlib_compress(&mt_bytes);

        let mut et_bytes = Vec::new();
        // entry 0: root
        et_bytes.extend_from_slice(&cityhash64(b"").to_le_bytes());
        et_bytes.extend_from_slice(&0u32.to_le_bytes());
        et_bytes.extend_from_slice(&1u16.to_le_bytes());
        et_bytes.push(1u8);
        et_bytes.push(0u8);
        // entry 1: manifest.sii
        et_bytes.extend_from_slice(&cityhash64(b"manifest.sii").to_le_bytes());
        et_bytes.extend_from_slice(&5u32.to_le_bytes());
        et_bytes.extend_from_slice(&1u16.to_le_bytes());
        et_bytes.push(0u8);
        et_bytes.push(0u8);
        let et_comp = zlib_compress(&et_bytes);

        let et_start = buf.len() as u64;
        buf.extend_from_slice(&et_comp);
        let mt_start = buf.len() as u64;
        buf.extend_from_slice(&mt_comp);

        buf[0..4].copy_from_slice(b"SCS#");
        buf[4..6].copy_from_slice(&2u16.to_le_bytes());
        buf[6..8].copy_from_slice(&0u16.to_le_bytes());
        buf[8..12].copy_from_slice(b"CITY");
        buf[12..16].copy_from_slice(&2u32.to_le_bytes());
        buf[16..20].copy_from_slice(&(et_comp.len() as u32).to_le_bytes());
        buf[20..24].copy_from_slice(&(meta_words.len() as u32).to_le_bytes());
        buf[24..28].copy_from_slice(&(mt_comp.len() as u32).to_le_bytes());
        buf[28..36].copy_from_slice(&et_start.to_le_bytes());
        buf[36..44].copy_from_slice(&mt_start.to_le_bytes());

        std::fs::write(&scs_path, &buf).unwrap();

        let mut arc = HashFsArchive::open(&scs_path).unwrap();
        assert_eq!(arc.version(), 2);
        let paths = arc.list_all_paths(100);
        assert_eq!(paths, vec!["manifest.sii".to_string()]);
        let mf = arc.read_entry("manifest.sii", 65536).unwrap();
        assert_eq!(mf, manifest_raw);
    }

    #[test]
    fn full_sha256_fingerprint_detects_middle_byte_modification() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("big.scs");
        let mut data = vec![0x42u8; 200_000];
        std::fs::write(&p, &data).unwrap();
        let fp1 = compute_full_file_fingerprint(&p).unwrap();
        assert!(fp1.starts_with("sha256:"));

        data[100_000] ^= 0xFF;
        std::fs::write(&p, &data).unwrap();
        let fp2 = compute_full_file_fingerprint(&p).unwrap();
        assert_ne!(fp1, fp2);
    }

    #[test]
    fn hashfs_v1_handles_zero_byte_entry_and_rejects_oob_csize_without_alloc() {
        let tmp = tempfile::tempdir().unwrap();
        let scs_path = tmp.path().join("edge_v1.scs");

        let mut buf = vec![0u8; 32 + 64];
        buf[0..4].copy_from_slice(b"SCS#");
        buf[4..6].copy_from_slice(&1u16.to_le_bytes());
        buf[6..8].copy_from_slice(&0u16.to_le_bytes());
        buf[8..12].copy_from_slice(b"CITY");
        buf[12..16].copy_from_slice(&2u32.to_le_bytes());
        buf[16..24].copy_from_slice(&32u64.to_le_bytes());

        // Entry 0: valid 0-byte file
        let e0 = 32;
        buf[e0..e0 + 8].copy_from_slice(&cityhash64(b"empty.txt").to_le_bytes());
        buf[e0 + 8..e0 + 16].copy_from_slice(&96u64.to_le_bytes());
        buf[e0 + 16..e0 + 20].copy_from_slice(&0u32.to_le_bytes());
        buf[e0 + 24..e0 + 28].copy_from_slice(&0u32.to_le_bytes());
        buf[e0 + 28..e0 + 32].copy_from_slice(&0u32.to_le_bytes());

        // Entry 1: bogus out-of-bounds csize (5 MiB on a 96-byte file)
        let e1 = 64;
        buf[e1..e1 + 8].copy_from_slice(&cityhash64(b"oob.bin").to_le_bytes());
        buf[e1 + 8..e1 + 16].copy_from_slice(&96u64.to_le_bytes());
        buf[e1 + 16..e1 + 20].copy_from_slice(&0u32.to_le_bytes());
        buf[e1 + 24..e1 + 28].copy_from_slice(&(5_000_000u32).to_le_bytes());
        buf[e1 + 28..e1 + 32].copy_from_slice(&(5_000_000u32).to_le_bytes());

        std::fs::write(&scs_path, &buf).unwrap();
        let mut arc = HashFsArchive::open(&scs_path).unwrap();
        assert_eq!(arc.read_entry("empty.txt", 1024), Some(Vec::new()));
        assert_eq!(arc.read_entry("oob.bin", 10 * 1024 * 1024), None);
    }

    #[test]
    fn hashfs_v1_falls_back_to_u32_start_offset_on_nonzero_padding() {
        let tmp = tempfile::tempdir().unwrap();
        let scs_path = tmp.path().join("pad_v1.scs");

        let payload = b"hello_pad";
        let mut buf = vec![0u8; 32 + 32];
        buf[0..4].copy_from_slice(b"SCS#");
        buf[4..6].copy_from_slice(&1u16.to_le_bytes());
        buf[6..8].copy_from_slice(&0u16.to_le_bytes());
        buf[8..12].copy_from_slice(b"CITY");
        buf[12..16].copy_from_slice(&1u32.to_le_bytes());
        // Valid u32 offset (32) in bytes 16..20, non-zero packer junk in bytes 20..24
        buf[16..20].copy_from_slice(&32u32.to_le_bytes());
        buf[20..24].copy_from_slice(&0xDEADBEEFu32.to_le_bytes());

        let off = buf.len() as u64;
        buf.extend_from_slice(payload);

        buf[32..40].copy_from_slice(&cityhash64(b"hi.txt").to_le_bytes());
        buf[40..48].copy_from_slice(&off.to_le_bytes());
        buf[48..52].copy_from_slice(&0u32.to_le_bytes());
        buf[56..60].copy_from_slice(&(payload.len() as u32).to_le_bytes());
        buf[60..64].copy_from_slice(&(payload.len() as u32).to_le_bytes());

        std::fs::write(&scs_path, &buf).unwrap();
        let mut arc = HashFsArchive::open(&scs_path).unwrap();
        assert_eq!(arc.read_entry("hi.txt", 1024), Some(payload.to_vec()));
    }

    #[test]
    fn full_dir_fingerprint_is_uncapped_and_order_independent() {
        let tmp = tempfile::tempdir().unwrap();
        for i in 0..50 {
            std::fs::write(
                tmp.path().join(format!("f_{i:03}.txt")),
                format!("data_{i}"),
            )
            .unwrap();
        }
        let paths = walk_dir_all_sorted(tmp.path());
        assert_eq!(paths.len(), 50);
        let fp1 = compute_full_dir_fingerprint(tmp.path()).unwrap();
        std::fs::write(tmp.path().join("f_049.txt"), "data_49_changed").unwrap();
        let fp2 = compute_full_dir_fingerprint(tmp.path()).unwrap();
        assert_ne!(fp1, fp2);
    }

    #[test]
    fn reads_synthetic_hashfs_v2_multi_meta_image_and_plain_payload() {
        let tmp = tempfile::tempdir().unwrap();
        let scs_path = tmp.path().join("test_v2_img.scs");

        let mut root_raw = Vec::new();
        root_raw.extend_from_slice(&2u32.to_le_bytes());
        root_raw.push(8u8);
        root_raw.push(8u8);
        root_raw.extend_from_slice(b"icon.dds");
        root_raw.extend_from_slice(b"badc.bin");
        let root_comp = zlib_compress(&root_raw);

        let dds_raw = b"DDS_FAKE_TEXTURE_DATA";
        let dds_comp = zlib_compress(dds_raw);
        let bad_raw = b"SHOULD_BE_SKIPPED";

        let mut buf = vec![0u8; 64];
        let root_block = (buf.len() / 16) as u32;
        buf.extend_from_slice(&root_comp);
        while !buf.len().is_multiple_of(16) {
            buf.push(0);
        }
        let dds_block = (buf.len() / 16) as u32;
        buf.extend_from_slice(&dds_comp);
        while !buf.len().is_multiple_of(16) {
            buf.push(0);
        }
        let bad_block = (buf.len() / 16) as u32;
        buf.extend_from_slice(bad_raw);
        while !buf.len().is_multiple_of(16) {
            buf.push(0);
        }

        let mut meta_words: Vec<u32> = Vec::new();
        // Entry 0 (root dir) at meta_idx = 0 (5 words)
        meta_words.extend_from_slice(&[
            0x8100_0001,
            (1u32 << 28) | (root_comp.len() as u32),
            root_raw.len() as u32,
            0,
            root_block,
        ]);
        // Entry 1 (icon.dds) at meta_idx = 5: 4-word 0x01 image meta + 5-word 0x80 plain payload
        meta_words.extend_from_slice(&[0x0100_0002, 0x0100_0100, 0x0000_0000, 0x0000_0000]);
        meta_words.extend_from_slice(&[
            0x8000_0002,
            (1u32 << 28) | (dds_comp.len() as u32),
            dds_raw.len() as u32,
            0,
            dds_block,
        ]);
        // Entry 2 (badc.bin) at meta_idx = 14: unknown compression flag 2
        meta_words.extend_from_slice(&[
            0x8000_0003,
            (2u32 << 28) | (bad_raw.len() as u32),
            bad_raw.len() as u32,
            0,
            bad_block,
        ]);

        let mt_bytes: Vec<u8> = meta_words.iter().flat_map(|w| w.to_le_bytes()).collect();
        let mt_comp = zlib_compress(&mt_bytes);

        let mut et_bytes = Vec::new();
        // entry 0: root (meta_idx=0, meta_count=1, flags=1)
        et_bytes.extend_from_slice(&cityhash64(b"").to_le_bytes());
        et_bytes.extend_from_slice(&0u32.to_le_bytes());
        et_bytes.extend_from_slice(&1u16.to_le_bytes());
        et_bytes.push(1u8);
        et_bytes.push(0u8);
        // entry 1: icon.dds (meta_idx=5, meta_count=2, flags=1 to confirm 0x80 overrides bogus dir flag)
        et_bytes.extend_from_slice(&cityhash64(b"icon.dds").to_le_bytes());
        et_bytes.extend_from_slice(&5u32.to_le_bytes());
        et_bytes.extend_from_slice(&2u16.to_le_bytes());
        et_bytes.push(1u8);
        et_bytes.push(0u8);
        // entry 2: badc.bin (meta_idx=14, meta_count=1, flags=0)
        et_bytes.extend_from_slice(&cityhash64(b"badc.bin").to_le_bytes());
        et_bytes.extend_from_slice(&14u32.to_le_bytes());
        et_bytes.extend_from_slice(&1u16.to_le_bytes());
        et_bytes.push(0u8);
        et_bytes.push(0u8);
        let et_comp = zlib_compress(&et_bytes);

        let et_start = buf.len() as u64;
        buf.extend_from_slice(&et_comp);
        let mt_start = buf.len() as u64;
        buf.extend_from_slice(&mt_comp);

        buf[0..4].copy_from_slice(b"SCS#");
        buf[4..6].copy_from_slice(&2u16.to_le_bytes());
        buf[6..8].copy_from_slice(&0u16.to_le_bytes());
        buf[8..12].copy_from_slice(b"CITY");
        buf[12..16].copy_from_slice(&3u32.to_le_bytes());
        buf[16..20].copy_from_slice(&(et_comp.len() as u32).to_le_bytes());
        buf[20..24].copy_from_slice(&(meta_words.len() as u32).to_le_bytes());
        buf[24..28].copy_from_slice(&(mt_comp.len() as u32).to_le_bytes());
        buf[28..36].copy_from_slice(&et_start.to_le_bytes());
        buf[36..44].copy_from_slice(&mt_start.to_le_bytes());

        std::fs::write(&scs_path, &buf).unwrap();

        let mut arc = HashFsArchive::open(&scs_path).unwrap();
        let icon_entry = arc.entries.get(&cityhash64(b"icon.dds")).unwrap();
        assert!(
            !icon_entry.is_dir,
            "0x01 + 0x80 must NOT be classified as a directory"
        );
        assert_eq!(
            arc.read_file_bytes("icon.dds", 1024),
            Some(dds_raw.to_vec())
        );
        assert_eq!(
            arc.read_file_bytes("badc.bin", 1024),
            None,
            "Unknown comp_flags must be rejected"
        );
    }

    #[test]
    fn reads_real_local_belka_hashfs_v2_if_installed() {
        let p = Path::new(
            r"C:\Program Files (x86)\Steam\steamapps\workshop\content\227300\2661499223\universal.scs",
        );
        if !p.is_file() {
            return;
        }
        let mut arc = HashFsArchive::open(p).unwrap();
        assert_eq!(arc.version(), 2);
        let paths = arc.list_all_paths(5000);
        assert!(paths.iter().any(|x| x.eq_ignore_ascii_case("manifest.sii")));
        assert!(paths.iter().any(|x| x.starts_with("def/")));
        let mf = arc.read_entry("manifest.sii", 512 * 1024).unwrap();
        let mf_txt = String::from_utf8_lossy(&mf);
        assert!(mf_txt.contains("SiiNunit"));
        let icon = arc.read_entry("bc.jpg", 5 * 1024 * 1024).unwrap();
        assert!(icon.len() > 1000);
    }

    #[test]
    fn validates_unix_ctime_seconds_and_nanoseconds_bounds() {
        assert!(!is_valid_unix_ctime(0, 0));
        assert!(!is_valid_unix_ctime(-1, 0));
        assert!(!is_valid_unix_ctime(1, -1));
        assert!(!is_valid_unix_ctime(1, 1_000_000_000));
        assert!(!is_valid_unix_ctime(1_700_000_000, i64::MAX));
        assert!(is_valid_unix_ctime(1, 0));
        assert!(is_valid_unix_ctime(1_700_000_000, 999_999_999));
    }
}
