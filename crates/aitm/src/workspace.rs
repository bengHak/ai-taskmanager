//! Cross-platform git repository, worktree, and folder identity resolution.
//!
//! Resolves a working directory (`cwd`) to its canonical repository (`git_common_dir`
//! and credential-stripped `remote_url_norm`), worktree (`worktree_root`, `worktree_name`,
//! `is_main_worktree`), and folder identity without ever executing slow I/O on the UI thread.
//! Persisted identities in `events.sqlite3` survive worktree deletion.
use crate::{telemetry::read_db, usage::events::Record};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
};

const MAX_GIT_POINTER_BYTES: u64 = 64 * 1024;
const MAX_GIT_COMMONDIR_BYTES: u64 = 4 * 1024;
const MAX_GIT_HEAD_BYTES: u64 = 4 * 1024;
const MAX_GIT_CONFIG_BYTES: u64 = 256 * 1024;
const MAX_ANCESTOR_WALK: usize = 64;

const WORKTREE_MARKERS: [&str; 2] = [".claude/worktrees/", ".git/worktrees/"];
const ENCODED_WORKTREE_MARKERS: [&str; 2] = ["--claude-worktrees-", "--git-worktrees-"];

/// Priority order of resolution sources when merging durable workspace records.
/// Higher rank upgrades lower rank; a verified repository identity is never erased
/// simply because the worktree path was later removed from disk.
pub(crate) fn source_rank(source: &str) -> u8 {
    match source {
        "git_fs" => 5,
        "orca_checkpoint" => 4,
        "opencode_db" | "hermes_db" => 3,
        "codex_meta" => 2,
        "path_marker" => 1,
        _ => 0,
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceUpsert {
    pub cwd_hash: String,
    pub cwd: String,
    pub claude_slug_hash: Option<String>,
    pub folder_label: String,
    pub repo_id: Option<String>,
    pub repo_name: Option<String>,
    pub repo_root: Option<String>,
    pub git_common_dir: Option<String>,
    pub remote_url_norm: Option<String>,
    pub worktree_id: Option<String>,
    pub worktree_root: Option<String>,
    pub worktree_name: Option<String>,
    pub is_main_worktree: Option<bool>,
    pub last_branch: Option<String>,
    pub resolution_source: String,
    /// `Some(true)` if verified present on disk, `Some(false)` if verified missing,
    /// `None` if existence was not checked during this observation.
    pub exists_on_disk: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWorkspaceUpsert {
    pub client: String,
    pub session_id: String,
    pub cwd_hash: String,
    pub git_branch: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceEntry {
    pub cwd_hash: String,
    pub claude_slug_hash: Option<String>,
    /// Local display path (for Desktop hover tooltips / Open folder only; never exported).
    pub cwd: String,
    pub folder_label: String,
    pub repo_id: Option<String>,
    pub repo_name: Option<String>,
    pub repo_root: Option<String>,
    pub git_common_dir: Option<String>,
    pub remote_url_norm: Option<String>,
    pub worktree_id: Option<String>,
    pub worktree_root: Option<String>,
    pub worktree_name: Option<String>,
    pub is_main_worktree: Option<bool>,
    pub last_branch: Option<String>,
    pub resolution_source: String,
    pub deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionWorkspace {
    pub client: String,
    pub session_id: String,
    pub cwd_hash: String,
    pub git_branch: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceCatalog {
    pub revision: u64,
    pub entries: Vec<WorkspaceEntry>,
    pub sessions: Vec<SessionWorkspace>,
}

/// Fast O(1) lookup table built once from a `WorkspaceCatalog`.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceLookup {
    entries: Vec<WorkspaceEntry>,
    by_cwd_hash: HashMap<String, usize>,
    by_claude_slug_hash: HashMap<String, usize>,
    by_session: HashMap<(String, String), (usize, Option<String>)>,
    repo_display_names: HashMap<String, String>,
}

impl WorkspaceLookup {
    pub fn from_catalog(catalog: &WorkspaceCatalog) -> Self {
        let mut by_cwd_hash = HashMap::with_capacity(catalog.entries.len());
        let mut by_claude_slug_hash = HashMap::new();
        let mut repo_names_by_id: BTreeMap<String, (String, Option<String>, Option<String>)> =
            BTreeMap::new();

        for (idx, entry) in catalog.entries.iter().enumerate() {
            by_cwd_hash.insert(entry.cwd_hash.clone(), idx);
            if let Some(slug) = &entry.claude_slug_hash {
                // Only map an unambiguous slug hash. If two distinct paths collide on
                // the same lossy Claude slug, prefer exact session_workspaces lookup.
                match by_claude_slug_hash.entry(slug.clone()) {
                    std::collections::hash_map::Entry::Vacant(v) => {
                        v.insert(Some(idx));
                    }
                    std::collections::hash_map::Entry::Occupied(mut o) => {
                        if *o.get() != Some(idx) {
                            o.insert(None);
                        }
                    }
                }
            }
            if let Some(repo_id) = &entry.repo_id {
                let name = entry
                    .repo_name
                    .clone()
                    .unwrap_or_else(|| entry.folder_label.clone());
                repo_names_by_id.entry(repo_id.clone()).or_insert_with(|| {
                    (name, entry.remote_url_norm.clone(), entry.repo_root.clone())
                });
            }
        }

        let by_claude_slug_hash = by_claude_slug_hash
            .into_iter()
            .filter_map(|(k, v)| v.map(|idx| (k, idx)))
            .collect();

        let mut by_session = HashMap::with_capacity(catalog.sessions.len());
        for s in &catalog.sessions {
            if let Some(&idx) = by_cwd_hash.get(&s.cwd_hash) {
                by_session.insert(
                    (s.client.clone(), s.session_id.clone()),
                    (idx, s.git_branch.clone()),
                );
            }
        }

        // Disambiguate distinct repositories that share the same basename.
        let mut name_counts: HashMap<String, usize> = HashMap::new();
        for (name, _, _) in repo_names_by_id.values() {
            *name_counts.entry(name.clone()).or_default() += 1;
        }
        let mut repo_display_names = HashMap::with_capacity(repo_names_by_id.len());
        for (repo_id, (name, remote, root)) in repo_names_by_id {
            let display = if name_counts.get(&name).copied().unwrap_or(0) > 1 {
                disambiguated_repo_name(&name, remote.as_deref(), root.as_deref(), &repo_id)
            } else {
                name
            };
            repo_display_names.insert(repo_id, display);
        }

        Self {
            entries: catalog.entries.clone(),
            by_cwd_hash,
            by_claude_slug_hash,
            by_session,
            repo_display_names,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entry_by_cwd_hash(&self, hash: &str) -> Option<&WorkspaceEntry> {
        self.by_cwd_hash.get(hash).map(|&idx| &self.entries[idx])
    }

    pub fn repo_display_name(&self, repo_id: &str) -> Option<&str> {
        self.repo_display_names.get(repo_id).map(String::as_str)
    }

    /// Local filesystem path for a folder ID (`cwd_hash`), for Desktop tooltips only.
    pub fn path_for_folder(&self, folder_id: &str) -> Option<&str> {
        self.entry_by_cwd_hash(folder_id).map(|e| e.cwd.as_str())
    }

    /// Local filesystem path for a worktree ID, for Desktop tooltips only.
    pub fn path_for_worktree(&self, worktree_id: &str) -> Option<&str> {
        if let Some(entry) = self.entry_by_cwd_hash(worktree_id) {
            return entry.worktree_root.as_deref().or(Some(entry.cwd.as_str()));
        }
        self.entries
            .iter()
            .find(|e| e.worktree_id.as_deref() == Some(worktree_id))
            .map(|e| e.worktree_root.as_deref().unwrap_or(&e.cwd))
    }

    /// Local filesystem root path for a repository ID, for Desktop tooltips only.
    pub fn path_for_repo(&self, repo_id: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|e| e.repo_id.as_deref() == Some(repo_id) && e.repo_root.is_some())
            .and_then(|e| e.repo_root.as_deref())
    }

    /// Parent repository display name for a folder ID, if inside a git repository.
    pub fn folder_parent_repo(&self, folder_id: &str) -> Option<&str> {
        let entry = self.entry_by_cwd_hash(folder_id)?;
        let repo_id = entry.repo_id.as_deref()?;
        self.repo_display_name(repo_id)
            .or(entry.repo_name.as_deref())
    }

    /// Metadata `(is_main_worktree, last_branch)` for a worktree ID.
    pub fn worktree_meta(&self, worktree_id: &str) -> Option<(Option<bool>, Option<&str>)> {
        let entry = self
            .entries
            .iter()
            .find(|e| e.worktree_id.as_deref() == Some(worktree_id) || e.cwd_hash == worktree_id)?;
        Some((entry.is_main_worktree, entry.last_branch.as_deref()))
    }

    /// Resolve a usage `Record` to its persisted workspace entry and optional session branch.
    ///
    /// Lookup order:
    /// 1. Exact `(client, session_id)` from `session_workspaces` (handles Claude Code's
    ///    lossy slugs and clients like Hermes that omit `workspace_key` in `tokscale-core`).
    /// 2. Exact `Record.project.0` (`cwd_hash`) match in `workspace_identities`.
    /// 3. Unambiguous `Record.project.0` (`claude_slug_hash`) match in `workspace_identities`.
    pub fn resolve_record(&self, record: &Record) -> Option<(&WorkspaceEntry, Option<&str>)> {
        if let Some(session_id) = record.session.as_deref() {
            if let Some((idx, branch)) = self
                .by_session
                .get(&(record.client.clone(), session_id.to_owned()))
            {
                let entry = &self.entries[*idx];
                return Some((entry, branch.as_deref().or(entry.last_branch.as_deref())));
            }
            if matches!(
                record.client.as_str(),
                "antigravity" | "antigravity-cli" | "antigravity-extension"
            ) {
                for alias in ["antigravity", "antigravity-cli", "antigravity-extension"] {
                    if alias != record.client
                        && let Some((idx, branch)) = self
                            .by_session
                            .get(&(alias.to_owned(), session_id.to_owned()))
                    {
                        let entry = &self.entries[*idx];
                        return Some((entry, branch.as_deref().or(entry.last_branch.as_deref())));
                    }
                }
            }
        }
        if let Some((hash, _)) = record.project.as_ref() {
            if let Some(&idx) = self.by_cwd_hash.get(hash) {
                let entry = &self.entries[idx];
                return Some((entry, entry.last_branch.as_deref()));
            }
            if let Some(&idx) = self.by_claude_slug_hash.get(hash) {
                let entry = &self.entries[idx];
                return Some((entry, entry.last_branch.as_deref()));
            }
        }
        None
    }
}

fn disambiguated_repo_name(
    name: &str,
    remote: Option<&str>,
    _root: Option<&str>,
    repo_id: &str,
) -> String {
    if let Some(remote) = remote {
        let parts: Vec<&str> = remote.split('/').filter(|s| !s.is_empty()).collect();
        if parts.len() >= 2 {
            return format!("{}/{}", parts[parts.len() - 2], parts[parts.len() - 1]);
        }
    }
    // Never include parent OS directory segments so local filesystem paths cannot leak.
    format!("{name} · {}", repo_id.get(..6).unwrap_or(repo_id))
}

pub fn sha256_hex(input: &str) -> String {
    format!("{:x}", Sha256::digest(input.as_bytes()))
}

pub fn cwd_hash(normalized_cwd: &str) -> String {
    sha256_hex(normalized_cwd)
}

pub fn claude_project_slug(path: &str) -> String {
    path.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' {
                ch
            } else {
                '-'
            }
        })
        .collect()
}

pub fn claude_slug_hash(path: &str) -> String {
    sha256_hex(&claude_project_slug(path))
}

/// Normalize POSIX, Windows drive, UNC, and Windows verbatim (`\\?\`) paths into
/// a canonical forward-slash representation with lexical `.` / `..` resolution.
pub fn normalize_path(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }

    // Strip Windows verbatim prefixes (`\\?\UNC\server\share` -> `//server/share`,
    // `\\?\C:\foo` -> `C:/foo`).
    let stripped = if let Some(rest) = trimmed
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| trimmed.strip_prefix(r"\\?\unc\"))
        .or_else(|| trimmed.strip_prefix("//?/UNC/"))
        .or_else(|| trimmed.strip_prefix("//?/unc/"))
    {
        format!("//{rest}")
    } else if let Some(rest) = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix("//?/"))
    {
        rest.to_owned()
    } else {
        trimmed.to_owned()
    };

    let preserve_unc = stripped.starts_with(r"\\") || stripped.starts_with("//");
    let mut slash = stripped.replace('\\', "/");

    let (prefix, rest) = if preserve_unc {
        ("//".to_owned(), slash.trim_start_matches('/').to_owned())
    } else if let Some((drive, tail)) = windows_drive_split(&slash) {
        (format!("{}:/", drive.to_ascii_uppercase()), tail.to_owned())
    } else if let Some(tail) = slash.strip_prefix('/') {
        ("/".to_owned(), tail.to_owned())
    } else {
        while slash.contains("//") {
            slash = slash.replace("//", "/");
        }
        (String::new(), slash)
    };

    let mut segments: Vec<&str> = Vec::new();
    for seg in rest.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if segments.last().is_some_and(|last| *last != "..") {
                    segments.pop();
                } else if prefix.is_empty() {
                    segments.push("..");
                }
            }
            other => segments.push(other),
        }
    }

    let joined = format!("{prefix}{}", segments.join("/"));
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

fn windows_drive_split(s: &str) -> Option<(char, &str)> {
    let mut chars = s.chars();
    let drive = chars.next()?;
    if !drive.is_ascii_alphabetic() {
        return None;
    }
    if chars.next()? != ':' {
        return None;
    }
    let rest = chars.as_str();
    rest.strip_prefix('/').map(|tail| (drive, tail))
}

pub fn is_explicit_path(normalized: &str) -> bool {
    normalized.starts_with("//")
        || normalized.starts_with('/')
        || windows_drive_split(normalized).is_some()
}

pub fn folder_label(normalized_cwd: &str) -> String {
    normalized_cwd
        .rsplit('/')
        .find(|seg| !seg.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| normalized_cwd.to_owned())
}

/// Normalize a git remote URL into a credential-free canonical `host/path` key
/// (e.g. `github.com/owner/repo`). Never retains passwords, tokens, or usernames.
pub fn normalize_remote_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }

    // Standard URLs: https://, http://, ssh://, git://, file://
    if let Some((_, after_scheme)) = trimmed.split_once("://") {
        if trimmed
            .get(..7)
            .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
        {
            let bytes = after_scheme.as_bytes();
            let raw_path = if bytes.len() >= 3
                && bytes[0] == b'/'
                && bytes[1].is_ascii_alphabetic()
                && bytes[2] == b':'
            {
                &after_scheme[1..]
            } else {
                after_scheme
            };
            let path = normalize_path(raw_path)?;
            let path = path.strip_suffix(".git").unwrap_or(&path);
            return (!path.is_empty()).then(|| format!("file:{path}"));
        }
        let (authority, path) = after_scheme.split_once('/')?;
        // Drop any user:token@ prefix.
        let host_port = authority.rsplit('@').next().unwrap_or(authority).trim();
        let host = strip_default_port(host_port).to_ascii_lowercase();
        let clean_path = clean_remote_path(path)?;
        if host.is_empty() {
            return None;
        }
        return Some(format!("{host}/{clean_path}"));
    }

    // SCP-like SSH syntax: git@github.com:owner/repo.git
    if let Some((left, path)) = trimmed.split_once(':')
        && !left.contains('/')
        && !left.contains('\\')
    {
        let host = left.rsplit('@').next().unwrap_or(left).trim();
        if host.is_empty() || host.len() == 1 {
            // Single-letter left side is a Windows drive path, not an SCP remote.
            return None;
        }
        let clean_path = clean_remote_path(path)?;
        return Some(format!("{}/{clean_path}", host.to_ascii_lowercase()));
    }

    None
}

fn strip_default_port(host_port: &str) -> &str {
    if host_port.starts_with('[') {
        return host_port;
    }
    match host_port.rsplit_once(':') {
        Some((host, port @ ("22" | "80" | "443"))) if !host.is_empty() => {
            let _ = port;
            host
        }
        _ => host_port,
    }
}

fn clean_remote_path(path: &str) -> Option<String> {
    let trimmed = path.trim().trim_matches('/');
    let trimmed = trimmed
        .strip_suffix(".git")
        .or_else(|| trimmed.strip_suffix(".GIT"))
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

pub fn repo_name_from_remote(remote_norm: &str) -> Option<String> {
    remote_norm
        .rsplit('/')
        .find(|seg| !seg.is_empty())
        .map(str::to_owned)
}

fn repo_id_from_git_common_dir(git_common_dir: &str) -> String {
    sha256_hex(&format!("git:{git_common_dir}"))
}

pub fn repo_id_from_remote(remote_norm: &str) -> String {
    sha256_hex(&format!("remote:{remote_norm}"))
}

fn repo_id_from_root(repo_root: &str) -> String {
    sha256_hex(&format!("root:{repo_root}"))
}

fn worktree_id_from_root(worktree_root: &str) -> String {
    sha256_hex(&format!("wt:{worktree_root}"))
}

/// Safely read a regular file up to `max_bytes`, checking `symlink_metadata` first
/// so FIFOs, sockets, or oversized files can never block or exhaust memory.
fn read_bounded_regular_file(path: &Path, max_bytes: u64) -> Option<String> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let meta = if meta.is_symlink() {
        std::fs::metadata(path).ok()?
    } else {
        meta
    };
    if !meta.is_file() || meta.len() > max_bytes {
        return None;
    }
    let mut text = String::new();
    File::open(path)
        .ok()?
        .take(max_bytes)
        .read_to_string(&mut text)
        .ok()?;
    Some(text)
}

fn read_git_head_branch(gitdir: &Path) -> Option<String> {
    let text = read_bounded_regular_file(&gitdir.join("HEAD"), MAX_GIT_HEAD_BYTES)?;
    let branch = text.trim().strip_prefix("ref: refs/heads/")?.trim();
    (!branch.is_empty() && !branch.chars().any(char::is_control)).then(|| branch.to_owned())
}

/// Parse `[remote "origin"] url = ...` from `<git_common_dir>/config`.
pub(crate) fn read_git_origin_url(git_common_dir: &Path) -> Option<String> {
    let text = read_bounded_regular_file(&git_common_dir.join("config"), MAX_GIT_CONFIG_BYTES)?;
    let mut in_origin = false;
    let mut first_remote_url: Option<String> = None;
    let mut in_any_remote = false;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let section = &line[1..line.len() - 1].trim();
            in_origin = section.eq_ignore_ascii_case("remote \"origin\"");
            in_any_remote = section
                .get(..7)
                .is_some_and(|p| p.eq_ignore_ascii_case("remote "));
            continue;
        }
        if (in_origin || (in_any_remote && first_remote_url.is_none()))
            && let Some((key, val)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
            && let Some(norm) = normalize_remote_url(val.trim().trim_matches('"'))
        {
            if in_origin {
                return Some(norm);
            }
            first_remote_url = Some(norm);
        }
    }
    first_remote_url
}

fn resolve_gitdir_from_dot_git_file(worktree_root: &Path, dot_git: &Path) -> Option<String> {
    let content = read_bounded_regular_file(dot_git, MAX_GIT_POINTER_BYTES)?;
    let pointer = content
        .lines()
        .find_map(|line| line.trim().strip_prefix("gitdir:"))?
        .trim();
    if pointer.is_empty() || pointer.chars().any(char::is_control) {
        return None;
    }
    let ptr_path = Path::new(pointer);
    let joined = if ptr_path.is_absolute()
        || pointer.starts_with('/')
        || pointer.starts_with(r"\\")
        || windows_drive_split(&pointer.replace('\\', "/")).is_some()
    {
        normalize_path(pointer)?
    } else {
        normalize_path(&worktree_root.join(pointer).to_string_lossy())?
    };
    Some(joined)
}

fn repo_root_from_gitdir_string(gitdir: &str) -> Option<(String, String)> {
    let (common, wt) = gitdir.rsplit_once("/worktrees/")?;
    if wt.is_empty() || common.is_empty() {
        return None;
    }
    let root = common.strip_suffix("/.git").unwrap_or(common);
    (!root.is_empty()).then(|| (common.to_owned(), root.to_owned()))
}

fn is_git_submodule_gitdir(gitdir: &str) -> bool {
    gitdir.contains("/.git/modules/") || gitdir.contains("/modules/")
}

/// Inspect the local filesystem (walking ancestors of `raw_cwd`) to resolve git repository,
/// worktree, branch, and remote origin URL.
///
/// Returns:
/// - `Some(WorkspaceUpsert)` with `resolution_source = "git_fs"` if inside a live git checkout/worktree
/// - `Some(WorkspaceUpsert)` with `resolution_source = "non_git"` if `raw_cwd` exists on disk outside git
/// - `Some(WorkspaceUpsert)` with `resolution_source = "path_marker"` if missing on disk but path/slug
///   carries an explicit `.git/worktrees/` or `.claude/worktrees/` marker
/// - `Some(WorkspaceUpsert)` with `resolution_source = "unresolved"` if missing on disk with no markers
/// - `None` only if `raw_cwd` cannot be normalized.
pub fn resolve_workspace_path(raw_cwd: &str) -> Option<WorkspaceUpsert> {
    let cwd = normalize_path(raw_cwd)?;
    let hash = cwd_hash(&cwd);
    let label = folder_label(&cwd);
    let slug_hash = is_explicit_path(&cwd).then(|| claude_slug_hash(&cwd));

    if is_explicit_path(&cwd) {
        let path = PathBuf::from(&cwd);
        let exists = std::fs::metadata(&path).is_ok_and(|m| m.is_dir());
        if exists {
            if let Some(resolved) = walk_ancestors_for_git(&path, &cwd, &hash, slug_hash.clone()) {
                return Some(resolved);
            }
            return Some(WorkspaceUpsert {
                cwd_hash: hash,
                cwd,
                claude_slug_hash: slug_hash,
                folder_label: label,
                repo_id: None,
                repo_name: None,
                repo_root: None,
                git_common_dir: None,
                remote_url_norm: None,
                worktree_id: None,
                worktree_root: None,
                worktree_name: None,
                is_main_worktree: None,
                last_branch: None,
                resolution_source: "non_git".into(),
                exists_on_disk: Some(true),
            });
        }
        // Directory missing on disk: try structural worktree markers before giving up.
        if let Some(marker) = resolve_path_marker(&cwd, &hash, slug_hash.clone()) {
            return Some(marker);
        }
        return Some(WorkspaceUpsert {
            cwd_hash: hash,
            cwd,
            claude_slug_hash: slug_hash,
            folder_label: label,
            repo_id: None,
            repo_name: None,
            repo_root: None,
            git_common_dir: None,
            remote_url_norm: None,
            worktree_id: None,
            worktree_root: None,
            worktree_name: None,
            is_main_worktree: None,
            last_branch: None,
            resolution_source: "unresolved".into(),
            exists_on_disk: Some(false),
        });
    }

    // Non-path key (e.g. encoded Claude slug `-Users-foo--claude-worktrees-bar`).
    resolve_encoded_slug_marker(&cwd, &hash)
}

fn canonical_git_dir(path: &Path) -> Option<String> {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    normalize_path(&resolved.to_string_lossy())
}

fn walk_ancestors_for_git(
    start: &Path,
    normalized_cwd: &str,
    hash: &str,
    slug_hash: Option<String>,
) -> Option<WorkspaceUpsert> {
    let mut current = Some(start);
    for _ in 0..MAX_ANCESTOR_WALK {
        let dir = current?;
        let dot_git = dir.join(".git");
        let meta = std::fs::symlink_metadata(&dot_git).ok().and_then(|m| {
            if m.is_symlink() {
                std::fs::metadata(&dot_git).ok()
            } else {
                Some(m)
            }
        });

        if let Some(meta) = meta {
            let wt_root =
                canonical_git_dir(dir).or_else(|| normalize_path(&dir.to_string_lossy()))?;
            if meta.is_dir() {
                let common = canonical_git_dir(&dot_git)?;
                let remote = read_git_origin_url(&dot_git);
                let branch = read_git_head_branch(&dot_git);
                let repo_name = folder_label(&wt_root);
                return Some(WorkspaceUpsert {
                    cwd_hash: hash.to_owned(),
                    cwd: normalized_cwd.to_owned(),
                    claude_slug_hash: slug_hash,
                    folder_label: folder_label(normalized_cwd),
                    repo_id: Some(repo_id_from_git_common_dir(&common)),
                    repo_name: Some(repo_name.clone()),
                    repo_root: Some(wt_root.clone()),
                    git_common_dir: Some(common),
                    remote_url_norm: remote,
                    worktree_id: Some(worktree_id_from_root(&wt_root)),
                    worktree_root: Some(wt_root),
                    worktree_name: Some(repo_name),
                    is_main_worktree: Some(true),
                    last_branch: branch,
                    resolution_source: "git_fs".into(),
                    exists_on_disk: Some(true),
                });
            }

            if meta.is_file()
                && let Some(gitdir_str) = resolve_gitdir_from_dot_git_file(dir, &dot_git)
            {
                let gitdir_path = PathBuf::from(&gitdir_str);
                let branch = read_git_head_branch(&gitdir_path);
                let commondir_rel = read_bounded_regular_file(
                    &gitdir_path.join("commondir"),
                    MAX_GIT_COMMONDIR_BYTES,
                )
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty() && !s.chars().any(char::is_control));

                // Linked worktree vs submodule detection.
                let linked_worktree = if is_git_submodule_gitdir(&gitdir_str) {
                    None
                } else if let Some(rel) = commondir_rel {
                    let common_path = if Path::new(&rel).is_absolute()
                        || rel.starts_with('/')
                        || windows_drive_split(&rel.replace('\\', "/")).is_some()
                    {
                        PathBuf::from(&rel)
                    } else {
                        gitdir_path.join(&rel)
                    };
                    canonical_git_dir(&common_path).map(|c| {
                        let root = c.strip_suffix("/.git").unwrap_or(&c).to_owned();
                        (c, root)
                    })
                } else {
                    repo_root_from_gitdir_string(&gitdir_str).and_then(|(c, _)| {
                        let canonical = canonical_git_dir(Path::new(&c))?;
                        let root = canonical
                            .strip_suffix("/.git")
                            .unwrap_or(&canonical)
                            .to_owned();
                        Some((canonical, root))
                    })
                };

                if let Some((common, repo_root)) = linked_worktree {
                    let remote = read_git_origin_url(Path::new(&common));
                    let repo_name = folder_label(&repo_root);
                    let wt_name = folder_label(&wt_root);
                    return Some(WorkspaceUpsert {
                        cwd_hash: hash.to_owned(),
                        cwd: normalized_cwd.to_owned(),
                        claude_slug_hash: slug_hash,
                        folder_label: folder_label(normalized_cwd),
                        repo_id: Some(repo_id_from_git_common_dir(&common)),
                        repo_name: Some(repo_name),
                        repo_root: Some(repo_root),
                        git_common_dir: Some(common),
                        remote_url_norm: remote,
                        worktree_id: Some(worktree_id_from_root(&wt_root)),
                        worktree_root: Some(wt_root),
                        worktree_name: Some(wt_name),
                        is_main_worktree: Some(false),
                        last_branch: branch,
                        resolution_source: "git_fs".into(),
                        exists_on_disk: Some(true),
                    });
                }

                // Submodule or standalone `.git` file pointing to its own gitdir.
                let canonical_gd = canonical_git_dir(&gitdir_path).unwrap_or(gitdir_str);
                let remote = read_git_origin_url(&gitdir_path);
                let repo_name = folder_label(&wt_root);
                return Some(WorkspaceUpsert {
                    cwd_hash: hash.to_owned(),
                    cwd: normalized_cwd.to_owned(),
                    claude_slug_hash: slug_hash,
                    folder_label: folder_label(normalized_cwd),
                    repo_id: Some(repo_id_from_git_common_dir(&canonical_gd)),
                    repo_name: Some(repo_name.clone()),
                    repo_root: Some(wt_root.clone()),
                    git_common_dir: Some(canonical_gd),
                    remote_url_norm: remote,
                    worktree_id: Some(worktree_id_from_root(&wt_root)),
                    worktree_root: Some(wt_root),
                    worktree_name: Some(repo_name),
                    is_main_worktree: Some(true),
                    last_branch: branch,
                    resolution_source: "git_fs".into(),
                    exists_on_disk: Some(true),
                });
            }
        }
        current = dir.parent();
    }
    None
}

fn find_segment_marker(key: &str, marker: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(offset) = key[from..].find(marker) {
        let index = from + offset;
        if index == 0 || key.as_bytes()[index - 1] == b'/' {
            return Some(index);
        }
        from = index + 1;
    }
    None
}

/// Resolve a deleted worktree whose path embeds `.claude/worktrees/<wt>` or
/// `.git/worktrees/<wt>`. If the parent repo still exists on disk, adopt its exact
/// `git_common_dir` and `remote_url_norm` so the deleted worktree shares the live `repo_id`.
fn resolve_path_marker(
    normalized_cwd: &str,
    hash: &str,
    slug_hash: Option<String>,
) -> Option<WorkspaceUpsert> {
    let (index, marker_len) = WORKTREE_MARKERS
        .iter()
        .filter_map(|m| find_segment_marker(normalized_cwd, m).map(|i| (i, m.len())))
        .filter(|(i, _)| !normalized_cwd[..*i].trim_end_matches('/').is_empty())
        .min()?;
    let repo_root = normalized_cwd[..index].trim_end_matches('/').to_owned();
    let after = &normalized_cwd[index + marker_len..];
    let wt_segment = after.split('/').find(|s| !s.is_empty())?;
    let wt_root = format!(
        "{repo_root}/{}{wt_segment}",
        &normalized_cwd[index..index + marker_len]
    );

    // If the parent repo still exists on disk, grab its exact git_common_dir & remote URL.
    let (repo_id, git_common_dir, remote) = if Path::new(&repo_root).join(".git").exists() {
        let parent_git = resolve_workspace_path(&repo_root);
        let rid = parent_git
            .as_ref()
            .and_then(|p| p.repo_id.clone())
            .unwrap_or_else(|| repo_id_from_root(&repo_root));
        let common = parent_git.as_ref().and_then(|p| p.git_common_dir.clone());
        let remote = parent_git.as_ref().and_then(|p| p.remote_url_norm.clone());
        (rid, common, remote)
    } else {
        (repo_id_from_root(&repo_root), None, None)
    };

    Some(WorkspaceUpsert {
        cwd_hash: hash.to_owned(),
        cwd: normalized_cwd.to_owned(),
        claude_slug_hash: slug_hash,
        folder_label: folder_label(normalized_cwd),
        repo_id: Some(repo_id),
        repo_name: Some(folder_label(&repo_root)),
        repo_root: Some(repo_root),
        git_common_dir,
        remote_url_norm: remote,
        worktree_id: Some(worktree_id_from_root(&wt_root)),
        worktree_root: Some(wt_root),
        worktree_name: Some(wt_segment.to_owned()),
        is_main_worktree: Some(false),
        last_branch: None,
        resolution_source: "path_marker".into(),
        exists_on_disk: Some(false),
    })
}

fn resolve_encoded_slug_marker(slug: &str, hash: &str) -> Option<WorkspaceUpsert> {
    let (index, marker_len) = ENCODED_WORKTREE_MARKERS
        .iter()
        .filter_map(|m| slug.find(m).map(|i| (i, m.len())))
        .filter(|(i, len)| *i > 0 && i + len < slug.len())
        .min()?;
    let repo_slug = &slug[..index];
    let mut worktree = &slug[index + marker_len..];
    while let Some((inner, inner_len)) = ENCODED_WORKTREE_MARKERS
        .iter()
        .filter_map(|m| worktree.find(m).map(|i| (i, m.len())))
        .filter(|(i, len)| *i > 0 && i + len < worktree.len())
        .min()
    {
        worktree = &worktree[inner + inner_len..];
    }
    let repo_name = repo_slug
        .rsplit('-')
        .find(|s| !s.is_empty())
        .unwrap_or(repo_slug)
        .to_owned();
    Some(WorkspaceUpsert {
        cwd_hash: hash.to_owned(),
        cwd: slug.to_owned(),
        claude_slug_hash: Some(hash.to_owned()),
        folder_label: worktree.to_owned(),
        repo_id: Some(sha256_hex(&format!("slug:{repo_slug}"))),
        repo_name: Some(repo_name),
        repo_root: None,
        git_common_dir: None,
        remote_url_norm: None,
        worktree_id: Some(sha256_hex(&format!("wt-slug:{slug}"))),
        worktree_root: None,
        worktree_name: Some(worktree.to_owned()),
        is_main_worktree: Some(false),
        last_branch: None,
        resolution_source: "path_marker".into(),
        exists_on_disk: Some(false),
    })
}

/// Sidecar entry written by `aitm-usage-events` when invoked internally by `aitm-daemon`
/// (with `AITM_WORKSPACE_SIDECAR`). Never crosses `aitm-usage-events` stdout or exports.
#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SidecarLine {
    Workspace {
        key_hash: String,
        raw_key: String,
    },
    Session {
        client: String,
        session_id: String,
        raw_cwd: String,
        #[serde(default)]
        git_branch: Option<String>,
        #[serde(default)]
        slug_hash: Option<String>,
    },
}

/// Read an internal workspace sidecar file and resolve every discovered path / session.
pub fn resolve_sidecar_file(path: &Path) -> (Vec<WorkspaceUpsert>, Vec<SessionWorkspaceUpsert>) {
    let Ok(file) = File::open(path) else {
        return (Vec::new(), Vec::new());
    };
    let mut workspaces = BTreeMap::<String, WorkspaceUpsert>::new();
    let mut sessions = Vec::new();
    // Sessions commonly share one checkout. Resolve its Git metadata only
    // once per sidecar and keep branch overrides local to each session.
    let mut paths = HashMap::<String, Option<WorkspaceUpsert>>::new();
    let mut resolve = |raw: String| {
        paths
            .entry(raw)
            .or_insert_with_key(|p| resolve_workspace_path(p))
            .clone()
    };

    for line in BufReader::new(file).lines().map_while(Result::ok) {
        let Ok(entry) = serde_json::from_str::<SidecarLine>(&line) else {
            continue;
        };
        match entry {
            SidecarLine::Workspace {
                key_hash: _,
                raw_key,
            } => {
                if let Some(resolved) = resolve(raw_key) {
                    workspaces
                        .entry(resolved.cwd_hash.clone())
                        .or_insert(resolved);
                }
            }
            SidecarLine::Session {
                client,
                session_id,
                raw_cwd,
                git_branch,
                slug_hash,
            } => {
                let Some(mut resolved) = resolve(raw_cwd) else {
                    continue;
                };
                if resolved.last_branch.is_none() {
                    resolved.last_branch.clone_from(&git_branch);
                }
                if resolved.claude_slug_hash.is_none() && slug_hash.is_some() {
                    resolved.claude_slug_hash = slug_hash;
                }
                let hash = resolved.cwd_hash.clone();
                workspaces
                    .entry(hash.clone())
                    .and_modify(|existing| {
                        if source_rank(&resolved.resolution_source)
                            > source_rank(&existing.resolution_source)
                        {
                            *existing = resolved.clone();
                        } else if existing.last_branch.is_none() {
                            existing.last_branch.clone_from(&resolved.last_branch);
                        }
                    })
                    .or_insert(resolved);
                sessions.push(SessionWorkspaceUpsert {
                    client,
                    session_id,
                    cwd_hash: hash,
                    git_branch,
                });
            }
        }
    }

    (workspaces.into_values().collect(), sessions)
}

/// Retroactive backfill from local provider databases so pre-existing deleted worktrees
/// (deleted before AITM began observing them) still group under their parent repository.
pub struct BackfillSources<'a> {
    pub codex_homes: &'a [PathBuf],
    pub opencode_home: Option<&'a Path>,
    pub hermes_home: Option<&'a Path>,
    pub orca_domain_db: Option<&'a Path>,
}

pub fn collect_default_provider_backfill() -> (Vec<WorkspaceUpsert>, Vec<SessionWorkspaceUpsert>) {
    if let Some(tokscale_home) = std::env::var_os("AITM_TOKSCALE_HOME") {
        let root = PathBuf::from(tokscale_home);
        let mut codex_homes = vec![root.join(".codex")];
        if let Some(explicit) = std::env::var_os("CODEX_HOME").map(PathBuf::from)
            && !codex_homes.contains(&explicit)
        {
            codex_homes.push(explicit);
        }
        let opencode_home = root.join(".local/share/opencode");
        let hermes_home = root.join(".hermes");
        let orca_db = std::env::var_os("ORCA_DATA_DIR")
            .filter(|v| !v.is_empty())
            .map(|d| PathBuf::from(d).join("agent-session-domain.db"));
        return collect_provider_backfill(&BackfillSources {
            codex_homes: &codex_homes,
            opencode_home: Some(&opencode_home),
            hermes_home: Some(&hermes_home),
            orca_domain_db: orca_db.as_deref(),
        });
    }
    let codex_homes = crate::discovery::default_codex_homes();
    let opencode_home = crate::discovery::default_opencode_home();
    let hermes_home = crate::discovery::default_hermes_home();
    let orca_domain_db = crate::discovery::default_orca_domain_db();
    collect_provider_backfill(&BackfillSources {
        codex_homes: &codex_homes,
        opencode_home: opencode_home.as_deref(),
        hermes_home: hermes_home.as_deref(),
        orca_domain_db: orca_domain_db.as_deref(),
    })
}

pub fn collect_provider_backfill(
    sources: &BackfillSources<'_>,
) -> (Vec<WorkspaceUpsert>, Vec<SessionWorkspaceUpsert>) {
    let mut workspaces = BTreeMap::<String, WorkspaceUpsert>::new();
    let mut sessions = Vec::new();

    for home in sources.codex_homes {
        backfill_codex_state_db(&home.join("state_5.sqlite"), &mut workspaces, &mut sessions);
    }
    if let Some(home) = sources.opencode_home {
        backfill_opencode_db(&home.join("opencode.db"), &mut workspaces, &mut sessions);
    }
    if let Some(home) = sources.hermes_home {
        backfill_hermes_db(&home.join("state.db"), &mut workspaces, &mut sessions);
    }
    if let Some(orca_db) = sources.orca_domain_db {
        backfill_orca_checkpoints(orca_db, &mut workspaces);
    }

    (workspaces.into_values().collect(), sessions)
}

fn merge_upsert(map: &mut BTreeMap<String, WorkspaceUpsert>, incoming: WorkspaceUpsert) {
    match map.entry(incoming.cwd_hash.clone()) {
        std::collections::btree_map::Entry::Vacant(v) => {
            v.insert(incoming);
        }
        std::collections::btree_map::Entry::Occupied(mut o) => {
            let cur = o.get_mut();
            let cur_rank = source_rank(&cur.resolution_source);
            let new_rank = source_rank(&incoming.resolution_source);
            if new_rank > cur_rank && (incoming.repo_id.is_some() || cur.repo_id.is_none()) {
                let kept_remote = incoming
                    .remote_url_norm
                    .or_else(|| cur.remote_url_norm.take());
                let kept_branch = incoming.last_branch.or_else(|| cur.last_branch.take());
                *cur = WorkspaceUpsert {
                    remote_url_norm: kept_remote,
                    last_branch: kept_branch,
                    ..incoming
                };
            } else {
                if cur.remote_url_norm.is_none() {
                    cur.remote_url_norm = incoming.remote_url_norm;
                }
                if cur.last_branch.is_none() {
                    cur.last_branch = incoming.last_branch;
                }
                if cur.claude_slug_hash.is_none() {
                    cur.claude_slug_hash = incoming.claude_slug_hash;
                }
            }
        }
    }
}

fn backfill_codex_state_db(
    db_path: &Path,
    workspaces: &mut BTreeMap<String, WorkspaceUpsert>,
    sessions: &mut Vec<SessionWorkspaceUpsert>,
) {
    if !db_path.is_file() {
        return;
    }
    let Ok(db) = read_db(db_path) else {
        return;
    };
    let Ok(mut stmt) = db.prepare(
        "SELECT id, cwd, git_origin_url, git_branch FROM threads WHERE cwd IS NOT NULL AND cwd != ''",
    ) else {
        return;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return;
    };
    let mut probed = HashMap::<String, Option<WorkspaceUpsert>>::new();
    while let Ok(Some(row)) = rows.next() {
        let Ok(id) = row.get::<_, String>(0) else {
            continue;
        };
        let Ok(raw_cwd) = row.get::<_, String>(1) else {
            continue;
        };
        let origin_url = row
            .get::<_, Option<String>>(2)
            .ok()
            .flatten()
            .and_then(|u| normalize_remote_url(&u));
        let branch = row
            .get::<_, Option<String>>(3)
            .ok()
            .flatten()
            .map(|b| b.trim().to_owned())
            .filter(|b| !b.is_empty());

        let Some(norm_cwd) = normalize_path(&raw_cwd) else {
            continue;
        };
        if !is_explicit_path(&norm_cwd) {
            continue;
        }
        let hash = cwd_hash(&norm_cwd);
        sessions.push(SessionWorkspaceUpsert {
            client: "codex".into(),
            session_id: id,
            cwd_hash: hash.clone(),
            git_branch: branch.clone(),
        });

        let base = probed
            .entry(norm_cwd.clone())
            .or_insert_with(|| resolve_workspace_path(&norm_cwd))
            .clone();

        if let Some(mut resolved) = base {
            if resolved.remote_url_norm.is_none() {
                resolved.remote_url_norm.clone_from(&origin_url);
            }
            if resolved.last_branch.is_none() {
                resolved.last_branch.clone_from(&branch);
            }
            if resolved.repo_id.is_none()
                && resolved.exists_on_disk == Some(false)
                && let Some(remote) = origin_url
            {
                resolved.repo_id = Some(repo_id_from_remote(&remote));
                resolved.repo_name =
                    repo_name_from_remote(&remote).or_else(|| Some(folder_label(&norm_cwd)));
                resolved.worktree_id = Some(worktree_id_from_root(&norm_cwd));
                resolved.worktree_root = Some(norm_cwd.clone());
                resolved.worktree_name = Some(folder_label(&norm_cwd));
                resolved.is_main_worktree = Some(false);
                resolved.resolution_source = "codex_meta".into();
            }
            merge_upsert(workspaces, resolved);
        }
    }
}

fn backfill_opencode_db(
    db_path: &Path,
    workspaces: &mut BTreeMap<String, WorkspaceUpsert>,
    sessions: &mut Vec<SessionWorkspaceUpsert>,
) {
    if !db_path.is_file() {
        return;
    }
    let Ok(db) = read_db(db_path) else {
        return;
    };
    let sql = "SELECT s.id, s.directory, p.worktree, w.branch
               FROM session s
               LEFT JOIN project p ON p.id = s.project_id
               LEFT JOIN workspace w ON w.id = s.workspace_id
               WHERE s.directory IS NOT NULL AND s.directory != ''";
    let fallback_sql = "SELECT s.id, s.directory, p.worktree, NULL
                        FROM session s
                        LEFT JOIN project p ON p.id = s.project_id
                        WHERE s.directory IS NOT NULL AND s.directory != ''";
    let Ok(mut stmt) = db.prepare(sql).or_else(|_| db.prepare(fallback_sql)) else {
        return;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return;
    };
    let mut probed = HashMap::<String, Option<WorkspaceUpsert>>::new();
    while let Ok(Some(row)) = rows.next() {
        let Ok(id) = row.get::<_, String>(0) else {
            continue;
        };
        let Ok(raw_dir) = row.get::<_, String>(1) else {
            continue;
        };
        let proj_worktree = row
            .get::<_, Option<String>>(2)
            .ok()
            .flatten()
            .and_then(|p| normalize_path(&p))
            .filter(|p| is_explicit_path(p) && p != "/");
        let branch = row
            .get::<_, Option<String>>(3)
            .ok()
            .flatten()
            .map(|b| b.trim().to_owned())
            .filter(|b| !b.is_empty());

        let Some(norm_cwd) = normalize_path(&raw_dir) else {
            continue;
        };
        if !is_explicit_path(&norm_cwd) {
            continue;
        }
        let hash = cwd_hash(&norm_cwd);
        sessions.push(SessionWorkspaceUpsert {
            client: "opencode".into(),
            session_id: id,
            cwd_hash: hash.clone(),
            git_branch: branch.clone(),
        });

        let base = probed
            .entry(norm_cwd.clone())
            .or_insert_with(|| resolve_workspace_path(&norm_cwd))
            .clone();
        if let Some(mut resolved) = base {
            if resolved.last_branch.is_none() {
                resolved.last_branch.clone_from(&branch);
            }
            if resolved.repo_id.is_none()
                && let Some(repo_root) = proj_worktree
            {
                let parent = probed
                    .entry(repo_root.clone())
                    .or_insert_with(|| resolve_workspace_path(&repo_root))
                    .clone();
                resolved.repo_id = parent
                    .as_ref()
                    .and_then(|p| p.repo_id.clone())
                    .or_else(|| Some(repo_id_from_root(&repo_root)));
                resolved.repo_name = Some(folder_label(&repo_root));
                resolved.repo_root = Some(repo_root.clone());
                resolved.git_common_dir = parent.as_ref().and_then(|p| p.git_common_dir.clone());
                resolved.remote_url_norm = parent.as_ref().and_then(|p| p.remote_url_norm.clone());
                resolved.worktree_id = Some(worktree_id_from_root(&norm_cwd));
                resolved.worktree_root = Some(norm_cwd.clone());
                resolved.worktree_name = Some(folder_label(&norm_cwd));
                resolved.is_main_worktree = Some(norm_cwd == repo_root);
                resolved.resolution_source = "opencode_db".into();
            }
            merge_upsert(workspaces, resolved);
        }
    }
}

fn backfill_hermes_db(
    db_path: &Path,
    workspaces: &mut BTreeMap<String, WorkspaceUpsert>,
    sessions: &mut Vec<SessionWorkspaceUpsert>,
) {
    if !db_path.is_file() {
        return;
    }
    let Ok(db) = read_db(db_path) else {
        return;
    };
    let Ok(mut stmt) = db.prepare(
        "SELECT id, cwd, git_repo_root, git_branch FROM sessions WHERE cwd IS NOT NULL AND cwd != ''",
    ) else {
        return;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return;
    };
    let mut probed = HashMap::<String, Option<WorkspaceUpsert>>::new();
    while let Ok(Some(row)) = rows.next() {
        let Ok(id) = row.get::<_, String>(0) else {
            continue;
        };
        let Ok(raw_cwd) = row.get::<_, String>(1) else {
            continue;
        };
        let repo_root = row
            .get::<_, Option<String>>(2)
            .ok()
            .flatten()
            .and_then(|p| normalize_path(&p))
            .filter(|p| is_explicit_path(p) && p != "/");
        let branch = row
            .get::<_, Option<String>>(3)
            .ok()
            .flatten()
            .map(|b| b.trim().to_owned())
            .filter(|b| !b.is_empty());

        let Some(norm_cwd) = normalize_path(&raw_cwd) else {
            continue;
        };
        if !is_explicit_path(&norm_cwd) {
            continue;
        }
        let hash = cwd_hash(&norm_cwd);
        sessions.push(SessionWorkspaceUpsert {
            client: "hermes".into(),
            session_id: id,
            cwd_hash: hash.clone(),
            git_branch: branch.clone(),
        });

        let base = probed
            .entry(norm_cwd.clone())
            .or_insert_with(|| resolve_workspace_path(&norm_cwd))
            .clone();
        if let Some(mut resolved) = base {
            if resolved.last_branch.is_none() {
                resolved.last_branch.clone_from(&branch);
            }
            if resolved.repo_id.is_none()
                && let Some(repo_root) = repo_root
            {
                let parent = probed
                    .entry(repo_root.clone())
                    .or_insert_with(|| resolve_workspace_path(&repo_root))
                    .clone();
                resolved.repo_id = parent
                    .as_ref()
                    .and_then(|p| p.repo_id.clone())
                    .or_else(|| Some(repo_id_from_root(&repo_root)));
                resolved.repo_name = Some(folder_label(&repo_root));
                resolved.repo_root = Some(repo_root.clone());
                resolved.git_common_dir = parent.as_ref().and_then(|p| p.git_common_dir.clone());
                resolved.remote_url_norm = parent.as_ref().and_then(|p| p.remote_url_norm.clone());
                resolved.worktree_id = Some(worktree_id_from_root(&norm_cwd));
                resolved.worktree_root = Some(norm_cwd.clone());
                resolved.worktree_name = Some(folder_label(&norm_cwd));
                resolved.is_main_worktree = Some(norm_cwd == repo_root);
                resolved.resolution_source = "hermes_db".into();
            }
            merge_upsert(workspaces, resolved);
        }
    }
}

fn backfill_orca_checkpoints(db_path: &Path, workspaces: &mut BTreeMap<String, WorkspaceUpsert>) {
    if !db_path.is_file() {
        return;
    }
    let Ok(db) = read_db(db_path) else {
        return;
    };
    let Ok(mut stmt) = db.prepare(
        "SELECT DISTINCT cwd, git_common_dir FROM journal_rewind_checkpoints
         WHERE cwd IS NOT NULL AND cwd != '' AND git_common_dir IS NOT NULL AND git_common_dir != ''",
    ) else {
        return;
    };
    let Ok(mut rows) = stmt.query([]) else {
        return;
    };
    while let Ok(Some(row)) = rows.next() {
        let Ok(raw_cwd) = row.get::<_, String>(0) else {
            continue;
        };
        let Ok(raw_common) = row.get::<_, String>(1) else {
            continue;
        };
        let Some(norm_cwd) = normalize_path(&raw_cwd) else {
            continue;
        };
        let Some(norm_common) = canonical_git_dir(Path::new(&raw_common)) else {
            continue;
        };
        if !is_explicit_path(&norm_cwd) || !is_explicit_path(&norm_common) {
            continue;
        }
        let exists = Path::new(&norm_cwd).is_dir();
        if exists && let Some(live) = resolve_workspace_path(&norm_cwd) {
            merge_upsert(workspaces, live);
            continue;
        }
        let repo_root = norm_common
            .strip_suffix("/.git")
            .unwrap_or(&norm_common)
            .to_owned();
        let remote = read_git_origin_url(Path::new(&norm_common));
        let is_main = norm_cwd == repo_root || norm_cwd.starts_with(&format!("{repo_root}/"));
        let wt_root = if is_main {
            repo_root.clone()
        } else {
            norm_cwd.clone()
        };
        merge_upsert(
            workspaces,
            WorkspaceUpsert {
                cwd_hash: cwd_hash(&norm_cwd),
                cwd: norm_cwd.clone(),
                claude_slug_hash: Some(claude_slug_hash(&norm_cwd)),
                folder_label: folder_label(&norm_cwd),
                repo_id: Some(repo_id_from_git_common_dir(&norm_common)),
                repo_name: Some(folder_label(&repo_root)),
                repo_root: Some(repo_root),
                git_common_dir: Some(norm_common),
                remote_url_norm: remote,
                worktree_id: Some(worktree_id_from_root(&wt_root)),
                worktree_root: Some(wt_root.clone()),
                worktree_name: Some(folder_label(&wt_root)),
                is_main_worktree: Some(is_main),
                last_branch: None,
                resolution_source: "orca_checkpoint".into(),
                exists_on_disk: Some(exists),
            },
        );
    }
}

/// Probe which tracked workspace paths currently exist vs are missing on disk.
/// Runs strictly off the UI thread.
pub fn probe_path_existence(entries: &[WorkspaceEntry]) -> (Vec<String>, Vec<String>) {
    let mut missing = Vec::new();
    let mut present = Vec::new();
    for entry in entries {
        if !is_explicit_path(&entry.cwd) {
            continue;
        }
        let target = entry.worktree_root.as_deref().unwrap_or(&entry.cwd);
        let exists = Path::new(target).is_dir();
        if exists && entry.deleted {
            present.push(entry.cwd_hash.clone());
        } else if !exists && !entry.deleted {
            missing.push(entry.cwd_hash.clone());
        }
    }
    (missing, present)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use std::process::Command;

    #[test]
    fn normalizes_posix_windows_unc_and_verbatim_paths() {
        assert_eq!(
            normalize_path(r"\\?\C:\Users\Dev\repo\sub\..\"),
            Some("C:/Users/Dev/repo".into())
        );
        assert_eq!(
            normalize_path(r"\\?\UNC\fileserver\share\team\repo\"),
            Some("//fileserver/share/team/repo".into())
        );
        assert_eq!(
            normalize_path("c:\\work\\proj//crates/./aitm"),
            Some("C:/work/proj/crates/aitm".into())
        );
        assert_eq!(normalize_path("/a/b/../c/"), Some("/a/c".into()));
        assert_eq!(normalize_path("/"), Some("/".into()));
        assert_eq!(normalize_path("C:\\"), Some("C:/".into()));
        assert_eq!(normalize_path("   "), None);
        assert_eq!(normalize_path("/bad\npath"), None);
    }

    #[test]
    fn normalizes_remote_urls_and_strips_credentials() {
        assert_eq!(
            normalize_remote_url("https://ghp_secret_token@github.com/BengHak/AI-TaskManager.git"),
            Some("github.com/benghak/ai-taskmanager".into())
        );
        assert_eq!(
            normalize_remote_url("git@github.com:BengHak/AI-TaskManager.git"),
            Some("github.com/benghak/ai-taskmanager".into())
        );
        assert_eq!(
            normalize_remote_url("ssh://git@github.com:22/BengHak/AI-TaskManager"),
            Some("github.com/benghak/ai-taskmanager".into())
        );
        let redacted = normalize_remote_url("https://user:supersecret@gitlab.com/org/app.git")
            .expect("valid remote");
        assert_eq!(redacted, "gitlab.com/org/app");
        assert!(!redacted.contains("supersecret"));
        assert!(!redacted.contains("user"));
        assert_eq!(
            normalize_remote_url("file:///C:/Users/Dev/repo.git"),
            Some("file:C:/Users/Dev/repo".into())
        );
    }

    #[test]
    fn resolves_main_repo_subdir_linked_worktree_submodule_and_non_git() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        // Main git repository + subdirectory.
        let main_repo = root.join("repos/alpha");
        let subdir = main_repo.join("crates/core");
        std::fs::create_dir_all(main_repo.join(".git/worktrees/feat-x")).unwrap();
        std::fs::create_dir_all(&subdir).unwrap();
        std::fs::write(main_repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            main_repo.join(".git/config"),
            "[remote \"origin\"]\n\turl = git@github.com:acme/alpha.git\n",
        )
        .unwrap();

        // External linked worktree (Orca-style layout outside the main repo).
        let wt = root.join("orca-workspaces/alpha/feat-x");
        let wt_sub = wt.join("apps/desktop");
        std::fs::create_dir_all(&wt_sub).unwrap();
        let wt_gitdir = main_repo.join(".git/worktrees/feat-x");
        std::fs::write(wt_gitdir.join("HEAD"), "ref: refs/heads/feat/x\n").unwrap();
        std::fs::write(wt_gitdir.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            wt.join(".git"),
            format!("gitdir: {}\n", wt_gitdir.display()),
        )
        .unwrap();

        // Submodule inside main repo must remain its own distinct repo.
        let submod = main_repo.join("vendor/sublib");
        let submod_gitdir = main_repo.join(".git/modules/vendor/sublib");
        std::fs::create_dir_all(&submod).unwrap();
        std::fs::create_dir_all(&submod_gitdir).unwrap();
        std::fs::write(submod_gitdir.join("HEAD"), "ref: refs/heads/stable\n").unwrap();
        std::fs::write(
            submod.join(".git"),
            format!("gitdir: {}\n", submod_gitdir.display()),
        )
        .unwrap();

        // Non-git folder.
        let plain = root.join("notes");
        std::fs::create_dir_all(&plain).unwrap();

        let main_res = resolve_workspace_path(main_repo.to_str().unwrap()).unwrap();
        let sub_res = resolve_workspace_path(subdir.to_str().unwrap()).unwrap();
        let wt_res = resolve_workspace_path(wt.to_str().unwrap()).unwrap();
        let wt_sub_res = resolve_workspace_path(wt_sub.to_str().unwrap()).unwrap();
        let submod_res = resolve_workspace_path(submod.to_str().unwrap()).unwrap();
        let plain_res = resolve_workspace_path(plain.to_str().unwrap()).unwrap();

        assert_eq!(main_res.resolution_source, "git_fs");
        assert_eq!(main_res.is_main_worktree, Some(true));
        assert_eq!(main_res.last_branch.as_deref(), Some("main"));
        assert_eq!(
            main_res.remote_url_norm.as_deref(),
            Some("github.com/acme/alpha")
        );

        // Subdirectory inside main checkout shares repo_id & worktree_id with main checkout,
        // while keeping its own distinct folder cwd_hash.
        assert_eq!(sub_res.repo_id, main_res.repo_id);
        assert_eq!(sub_res.worktree_id, main_res.worktree_id);
        assert_ne!(sub_res.cwd_hash, main_res.cwd_hash);
        assert_eq!(sub_res.folder_label, "core");

        // Linked worktree and its subdirectory share repo_id with main checkout,
        // have distinct worktree_id, and is_main_worktree = false.
        assert_eq!(wt_res.repo_id, main_res.repo_id);
        assert_ne!(wt_res.worktree_id, main_res.worktree_id);
        assert_eq!(wt_res.is_main_worktree, Some(false));
        assert_eq!(wt_res.worktree_name.as_deref(), Some("feat-x"));
        assert_eq!(wt_res.last_branch.as_deref(), Some("feat/x"));
        assert_eq!(wt_sub_res.repo_id, main_res.repo_id);
        assert_eq!(wt_sub_res.worktree_id, wt_res.worktree_id);
        assert_ne!(wt_sub_res.cwd_hash, wt_res.cwd_hash);

        // Submodule has a distinct repo_id.
        assert_ne!(submod_res.repo_id, main_res.repo_id);
        assert_eq!(submod_res.repo_name.as_deref(), Some("sublib"));

        // Non-git folder has repo_id = None.
        assert_eq!(plain_res.resolution_source, "non_git");
        assert_eq!(plain_res.repo_id, None);
    }

    #[test]
    fn persisted_worktree_survives_real_git_worktree_remove() {
        if Command::new("git").arg("--version").output().is_err() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let main_repo = tmp.path().join("ai-demo");
        let linked_wt = tmp.path().join("external-worktrees/ai-demo/feature-quota");
        std::fs::create_dir_all(&main_repo).unwrap();
        std::fs::create_dir_all(linked_wt.parent().unwrap()).unwrap();

        let run_git = |cwd: &Path, args: &[&str]| {
            let status = Command::new("git")
                .current_dir(cwd)
                .args(args)
                .env("GIT_AUTHOR_NAME", "AITM Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "AITM Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .status()
                .expect("run git");
            assert!(status.success(), "git {args:?} failed");
        };
        run_git(&main_repo, &["init", "-b", "main"]);
        std::fs::write(main_repo.join("README.md"), "hello\n").unwrap();
        run_git(&main_repo, &["add", "README.md"]);
        run_git(&main_repo, &["commit", "-m", "init"]);
        run_git(
            &main_repo,
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/acme/ai-demo.git",
            ],
        );
        run_git(
            &main_repo,
            &[
                "worktree",
                "add",
                "-b",
                "feat/quota",
                linked_wt.to_str().unwrap(),
            ],
        );

        let mut store = Store::open(&tmp.path().join("events.sqlite3")).unwrap();
        let main_up = resolve_workspace_path(main_repo.to_str().unwrap()).unwrap();
        let wt_up = resolve_workspace_path(linked_wt.to_str().unwrap()).unwrap();
        assert_eq!(main_up.repo_id, wt_up.repo_id);
        assert_eq!(wt_up.is_main_worktree, Some(false));
        assert_eq!(wt_up.last_branch.as_deref(), Some("feat/quota"));

        store
            .upsert_workspace_identities(&[main_up.clone(), wt_up.clone()], &[], 1_000)
            .unwrap();

        // Now permanently delete the worktree using `git worktree remove`.
        run_git(
            &main_repo,
            &["worktree", "remove", "--force", linked_wt.to_str().unwrap()],
        );
        assert!(!linked_wt.exists());

        // Re-scanning the deleted path now returns unresolved (`exists_on_disk = Some(false)`).
        let post_delete = resolve_workspace_path(linked_wt.to_str().unwrap()).unwrap();
        assert_eq!(post_delete.resolution_source, "unresolved");
        assert_eq!(post_delete.repo_id, None);
        assert_eq!(post_delete.exists_on_disk, Some(false));

        // Upserting the post-delete scan MUST NOT erase the persisted repo/worktree attribution,
        // and MUST mark the worktree as deleted.
        store
            .upsert_workspace_identities(&[post_delete], &[], 2_000)
            .unwrap();
        let catalog = store.workspace_catalog().unwrap();
        let wt_entry = catalog
            .entries
            .iter()
            .find(|e| e.cwd_hash == wt_up.cwd_hash)
            .expect("persisted worktree entry");
        assert!(wt_entry.deleted);
        assert_eq!(wt_entry.repo_id, main_up.repo_id);
        assert_eq!(wt_entry.repo_name.as_deref(), Some("ai-demo"));
        assert_eq!(wt_entry.worktree_id, wt_up.worktree_id);
        assert_eq!(wt_entry.worktree_name.as_deref(), Some("feature-quota"));
        assert_eq!(wt_entry.is_main_worktree, Some(false));
        assert_eq!(wt_entry.last_branch.as_deref(), Some("feat/quota"));
        assert_eq!(wt_entry.resolution_source, "git_fs");
    }

    #[test]
    fn backfills_preexisting_deleted_worktrees_from_codex_opencode_hermes_and_orca() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();

        // Live main checkout so remote_url reconciliation can merge Codex deleted worktrees!
        let live_repo = root.join("repos/myrepo");
        std::fs::create_dir_all(live_repo.join(".git")).unwrap();
        std::fs::write(live_repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        std::fs::write(
            live_repo.join(".git/config"),
            "[remote \"origin\"]\n\turl = https://github.com/org/myrepo.git\n",
        )
        .unwrap();

        // Codex state_5.sqlite with a deleted external worktree carrying git_origin_url.
        let codex_home = root.join("codex");
        std::fs::create_dir_all(&codex_home).unwrap();
        let codex_deleted = root.join("orca/workspaces/myrepo/deleted-codex-wt");
        let cdb = rusqlite::Connection::open(codex_home.join("state_5.sqlite")).unwrap();
        cdb.execute(
            "CREATE TABLE threads(id TEXT PRIMARY KEY, cwd TEXT, git_origin_url TEXT, git_branch TEXT)",
            [],
        )
        .unwrap();
        cdb.execute(
            "INSERT INTO threads VALUES(?1, ?2, ?3, ?4)",
            rusqlite::params![
                "thread-del-1",
                codex_deleted.to_str().unwrap(),
                "git@github.com:org/myrepo.git",
                "feat/old-codex"
            ],
        )
        .unwrap();
        drop(cdb);

        // OpenCode DB with a deleted worktree linked via project.worktree.
        let opencode_home = root.join("opencode");
        std::fs::create_dir_all(&opencode_home).unwrap();
        let oc_deleted = root.join("orca/workspaces/myrepo/deleted-oc-wt");
        let ocdb = rusqlite::Connection::open(opencode_home.join("opencode.db")).unwrap();
        ocdb.execute_batch(
            "CREATE TABLE project(id TEXT PRIMARY KEY, worktree TEXT NOT NULL);
             CREATE TABLE workspace(id TEXT PRIMARY KEY, branch TEXT);
             CREATE TABLE session(id TEXT PRIMARY KEY, project_id TEXT, workspace_id TEXT, directory TEXT);",
        )
        .unwrap();
        ocdb.execute(
            "INSERT INTO project VALUES('p1', ?1)",
            [live_repo.to_str().unwrap()],
        )
        .unwrap();
        ocdb.execute("INSERT INTO workspace VALUES('w1', 'feat/oc')", [])
            .unwrap();
        ocdb.execute(
            "INSERT INTO session VALUES('oc-sess-1', 'p1', 'w1', ?1)",
            [oc_deleted.to_str().unwrap()],
        )
        .unwrap();
        drop(ocdb);

        // Orca domain DB checkpoint linking a deleted worktree directly to git_common_dir.
        let orca_db = root.join("agent-session-domain.db");
        let orca_deleted = root.join("orca/workspaces/myrepo/deleted-orca-wt");
        let odb = rusqlite::Connection::open(&orca_db).unwrap();
        odb.execute(
            "CREATE TABLE journal_rewind_checkpoints(session_id TEXT, item_id TEXT, cwd TEXT, git_common_dir TEXT)",
            [],
        )
        .unwrap();
        odb.execute(
            "INSERT INTO journal_rewind_checkpoints VALUES('s1', 'i1', ?1, ?2)",
            [
                orca_deleted.to_str().unwrap(),
                live_repo.join(".git").to_str().unwrap(),
            ],
        )
        .unwrap();
        drop(odb);

        let mut store = Store::open(&root.join("events.sqlite3")).unwrap();
        let live_up = resolve_workspace_path(live_repo.to_str().unwrap()).unwrap();
        let (backfill_ws, backfill_sessions) = collect_provider_backfill(&BackfillSources {
            codex_homes: &[codex_home],
            opencode_home: Some(&opencode_home),
            hermes_home: None,
            orca_domain_db: Some(&orca_db),
        });
        let mut all_ws = vec![live_up.clone()];
        all_ws.extend(backfill_ws);
        store
            .upsert_workspace_identities(&all_ws, &backfill_sessions, 5_000)
            .unwrap();

        let catalog = store.workspace_catalog().unwrap();
        for (path, expected_name) in [
            (&codex_deleted, "deleted-codex-wt"),
            (&oc_deleted, "deleted-oc-wt"),
            (&orca_deleted, "deleted-orca-wt"),
        ] {
            let norm = normalize_path(path.to_str().unwrap()).unwrap();
            let entry = catalog
                .entries
                .iter()
                .find(|e| e.cwd == norm)
                .unwrap_or_else(|| panic!("missing {expected_name}"));
            assert!(entry.deleted, "{expected_name} should be marked deleted");
            assert_eq!(
                entry.repo_id, live_up.repo_id,
                "{expected_name} must reconcile to the live repo_id"
            );
            assert_eq!(entry.worktree_name.as_deref(), Some(expected_name));
        }
    }

    #[test]
    fn rejects_oversized_dot_git_files_safely() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("huge");
        std::fs::create_dir_all(&dir).unwrap();
        let blob = "a".repeat((MAX_GIT_POINTER_BYTES + 1024) as usize);
        std::fs::write(dir.join(".git"), blob).unwrap();
        let res = resolve_workspace_path(dir.to_str().unwrap()).unwrap();
        assert_eq!(res.resolution_source, "non_git");
        assert_eq!(res.repo_id, None);
    }
}
