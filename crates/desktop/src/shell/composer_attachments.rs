//! Pending composer attachments, Windows clipboard BMP/TIFF -> PNG transcoding, native file
//! picking, and staging into `<workspace_root>/.massorca/attachments/` (Bug A).

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{ClipboardEntry, Context, Entity, Image, ImageFormat, PathPromptOptions, SharedString};
use massorca_ui::components::composer::{Attachment, AttachmentPreview, Composer};

use super::Shell;

/// Maximum attachments allowed on a single prompt (matches `core-agents`).
pub(super) const MAX_ATTACHMENTS: usize = 10;
/// Maximum size in bytes of one image attachment after PNG normalization (3 MiB).
pub(super) const MAX_IMAGE_BYTES: u64 = 3 * 1024 * 1024;
/// Maximum size in bytes of one non-image file attachment (1 MiB).
pub(super) const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Upper bound on raw uncompressed raster bytes (e.g. Windows CF_DIB BMP/TIFF) before PNG encoding.
const MAX_RAW_RASTER_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum AttachmentPayload {
    File(PathBuf),
    Bytes {
        data: Vec<u8>,
        extension: &'static str,
    },
}

#[derive(Clone, Debug)]
pub(super) struct PendingAttachment {
    pub id: u64,
    pub name: String,
    pub payload: AttachmentPayload,
    pub preview: AttachmentPreview,
}

#[derive(Debug, Default)]
pub(super) struct PendingComposerAttachments {
    next_id: u64,
    items: Vec<PendingAttachment>,
}

impl PendingComposerAttachments {
    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(super) fn items(&self) -> &[PendingAttachment] {
        &self.items
    }

    pub(super) fn clear(&mut self) {
        self.items.clear();
    }

    pub(super) fn take_all(&mut self) -> Vec<PendingAttachment> {
        std::mem::take(&mut self.items)
    }

    pub(super) fn restore(&mut self, mut items: Vec<PendingAttachment>) {
        if items.is_empty() {
            return;
        }
        let max_id = items.iter().map(|item| item.id).max().unwrap_or(0);
        self.next_id = self.next_id.max(max_id);
        if !self.items.is_empty() {
            items.append(&mut self.items);
        }
        self.items = items;
    }

    pub(super) fn remove(&mut self, id: u64) -> bool {
        let Some(pos) = self.items.iter().position(|item| item.id == id) else {
            return false;
        };
        self.items.remove(pos);
        true
    }

    pub(super) fn add_clipboard_image(&mut self, image: &Image) -> Result<(), String> {
        if self.items.len() >= MAX_ATTACHMENTS {
            return Err(format!(
                "You can attach at most {MAX_ATTACHMENTS} files per message."
            ));
        }
        let id = self.next_id + 1;
        let (name, payload, preview) = prepare_clipboard_image(image, id)?;
        self.next_id = id;
        self.items.push(PendingAttachment {
            id,
            name,
            payload,
            preview,
        });
        Ok(())
    }

    pub(super) fn add_paths(&mut self, paths: &[PathBuf]) -> Result<(), String> {
        let mut errors = Vec::new();
        for path in paths {
            if self.already_attached(path) {
                continue;
            }
            if self.items.len() >= MAX_ATTACHMENTS {
                errors.push(format!(
                    "You can attach at most {MAX_ATTACHMENTS} files per message."
                ));
                break;
            }
            let id = self.next_id + 1;
            match prepare_file_path(path) {
                Ok((name, payload, preview)) => {
                    self.next_id = id;
                    self.items.push(PendingAttachment {
                        id,
                        name,
                        payload,
                        preview,
                    });
                }
                Err(err) => errors.push(err),
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join(" "))
        }
    }

    fn already_attached(&self, candidate: &Path) -> bool {
        let canonical = std::fs::canonicalize(candidate).ok();
        self.items.iter().any(|item| match &item.payload {
            AttachmentPayload::File(existing) => {
                existing == candidate
                    || canonical
                        .as_ref()
                        .is_some_and(|c| std::fs::canonicalize(existing).ok().as_ref() == Some(c))
            }
            AttachmentPayload::Bytes { .. } => false,
        })
    }

    pub(super) fn sync_to_composer(&self, composer: &Entity<Composer>, cx: &mut gpui::App) {
        let chips: Vec<Attachment> = self
            .items
            .iter()
            .map(|item| Attachment {
                id: item.id,
                name: SharedString::from(item.name.clone()),
            })
            .collect();
        let previews: HashMap<u64, AttachmentPreview> = self
            .items
            .iter()
            .map(|item| (item.id, item.preview.clone()))
            .collect();
        composer.update(cx, |composer, cx| {
            composer.set_attachments(chips, cx);
            composer.set_attachment_previews(previews, cx);
        });
    }
}

/// Per-start-composer pending attachments (`HOME_START` and workspace start pages).
#[derive(Debug, Default)]
pub(super) struct PendingStartAttachments {
    by_workspace: HashMap<String, PendingComposerAttachments>,
}

impl PendingStartAttachments {
    pub(super) fn entry_mut(&mut self, workspace: &str) -> &mut PendingComposerAttachments {
        self.by_workspace.entry(workspace.to_owned()).or_default()
    }

    pub(super) fn take(&mut self, workspace: &str) -> Vec<PendingAttachment> {
        self.by_workspace
            .get_mut(workspace)
            .map(PendingComposerAttachments::take_all)
            .unwrap_or_default()
    }
}

/// Stages `items` into `<workspace_root>/.massorca/attachments/`, or reuses workspace-relative
/// paths when an unmodified file already resides inside `workspace_root`.
pub(super) fn stage_attachments_into(
    items: &[PendingAttachment],
    workspace_root: &Path,
) -> Result<Vec<String>, String> {
    if items.is_empty() {
        return Ok(Vec::new());
    }
    let canonical_root =
        std::fs::canonicalize(workspace_root).unwrap_or_else(|_| workspace_root.to_path_buf());
    let staging_dir = canonical_root.join(".massorca").join("attachments");
    let mut staged_paths = Vec::with_capacity(items.len());
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());

    for item in items {
        match &item.payload {
            AttachmentPayload::File(src) => {
                if let Ok(canon_src) = std::fs::canonicalize(src)
                    && let Ok(rel) = canon_src.strip_prefix(&canonical_root)
                {
                    let relative = slash_path(rel);
                    if !relative.is_empty() {
                        staged_paths.push(relative);
                        continue;
                    }
                }
                std::fs::create_dir_all(&staging_dir)
                    .map_err(|err| format!("Could not prepare attachments folder: {err}"))?;
                let file_name = unique_staged_name(item.id, stamp, &item.name, None, &staging_dir);
                let dest = staging_dir.join(&file_name);
                std::fs::copy(src, &dest)
                    .map_err(|err| format!("Could not stage '{}': {err}", item.name))?;
                staged_paths.push(format!(".massorca/attachments/{file_name}"));
            }
            AttachmentPayload::Bytes { data, extension } => {
                std::fs::create_dir_all(&staging_dir)
                    .map_err(|err| format!("Could not prepare attachments folder: {err}"))?;
                let file_name =
                    unique_staged_name(item.id, stamp, &item.name, Some(extension), &staging_dir);
                let dest = staging_dir.join(&file_name);
                std::fs::write(&dest, data)
                    .map_err(|err| format!("Could not stage '{}': {err}", item.name))?;
                staged_paths.push(format!(".massorca/attachments/{file_name}"));
            }
        }
    }
    Ok(staged_paths)
}

/// Stages `items` into `<workspace_root>/.massorca/attachments/` when `workspace_root` is known,
/// or into a fallback temp staging directory when starting without a workspace yet.
#[allow(dead_code)]
pub(super) fn stage_attachments_into_or_fallback(
    items: &[PendingAttachment],
    workspace_root: Option<&Path>,
) -> Result<Vec<String>, String> {
    match workspace_root {
        Some(root) => stage_attachments_into(items, root),
        None => {
            if items.is_empty() {
                return Ok(Vec::new());
            }
            let fallback = std::env::temp_dir().join("massorca-attachments");
            std::fs::create_dir_all(&fallback)
                .map_err(|err| format!("Could not prepare fallback attachments folder: {err}"))?;
            let rels = stage_attachments_into(items, &fallback)?;
            Ok(rels
                .into_iter()
                .map(|rel| fallback.join(rel).to_string_lossy().into_owned())
                .collect())
        }
    }
}

fn prepare_clipboard_image(
    image: &Image,
    index: u64,
) -> Result<(String, AttachmentPayload, AttachmentPreview), String> {
    match image.format {
        ImageFormat::Bmp => {
            let (png, width, height) = transcode_to_png(&image.bytes, image::ImageFormat::Bmp)?;
            let detail = Some(SharedString::from(format_bytes(png.len() as u64)));
            let gpui_image = Arc::new(Image::from_bytes(ImageFormat::Png, png.clone()));
            Ok((
                format!("pasted-image-{index}.png"),
                AttachmentPayload::Bytes {
                    data: png,
                    extension: "png",
                },
                AttachmentPreview::image(gpui_image, width, height, detail),
            ))
        }
        ImageFormat::Tiff => {
            let (png, width, height) = transcode_to_png(&image.bytes, image::ImageFormat::Tiff)?;
            let detail = Some(SharedString::from(format_bytes(png.len() as u64)));
            let gpui_image = Arc::new(Image::from_bytes(ImageFormat::Png, png.clone()));
            Ok((
                format!("pasted-image-{index}.png"),
                AttachmentPayload::Bytes {
                    data: png,
                    extension: "png",
                },
                AttachmentPreview::image(gpui_image, width, height, detail),
            ))
        }
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::Webp => {
            let len = image.bytes.len() as u64;
            if len > MAX_IMAGE_BYTES {
                return Err(format!(
                    "Pasted image exceeds the 3 MiB limit ({}).",
                    format_bytes(len)
                ));
            }
            let (ext, img_fmt) = match image.format {
                ImageFormat::Png => ("png", image::ImageFormat::Png),
                ImageFormat::Jpeg => ("jpg", image::ImageFormat::Jpeg),
                ImageFormat::Gif => ("gif", image::ImageFormat::Gif),
                ImageFormat::Webp => ("webp", image::ImageFormat::WebP),
                _ => unreachable!(),
            };
            let (width, height) = image_dimensions(&image.bytes, img_fmt);
            let detail = Some(SharedString::from(format_bytes(len)));
            let gpui_image = Arc::new(image.clone());
            Ok((
                format!("pasted-image-{index}.{ext}"),
                AttachmentPayload::Bytes {
                    data: image.bytes.clone(),
                    extension: ext,
                },
                AttachmentPreview::image(gpui_image, width, height, detail),
            ))
        }
        ImageFormat::Svg => {
            let len = image.bytes.len() as u64;
            if len > MAX_FILE_BYTES {
                return Err(format!(
                    "Pasted SVG exceeds the 1 MiB limit ({}).",
                    format_bytes(len)
                ));
            }
            if std::str::from_utf8(&image.bytes).is_err() {
                return Err("Pasted SVG is not valid UTF-8 text.".to_owned());
            }
            let detail = Some(SharedString::from(format_bytes(len)));
            let gpui_image = Arc::new(image.clone());
            Ok((
                format!("pasted-image-{index}.svg"),
                AttachmentPayload::Bytes {
                    data: image.bytes.clone(),
                    extension: "svg",
                },
                AttachmentPreview::image(gpui_image, 0, 0, detail),
            ))
        }
        other => Err(format!("Unsupported clipboard image format: {other:?}")),
    }
}

fn prepare_file_path(
    path: &Path,
) -> Result<(String, AttachmentPayload, AttachmentPreview), String> {
    let meta = std::fs::metadata(path)
        .map_err(|err| format!("Could not read '{}': {err}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("'{}' is not a regular file.", path.display()));
    }
    let raw_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| format!("'{}' has an invalid file name.", path.display()))?;
    if raw_name.chars().any(char::is_control) {
        return Err("Attachment file name contains control characters.".to_owned());
    }
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    match ext.as_str() {
        "bmp" | "tif" | "tiff" => {
            if meta.len() > MAX_RAW_RASTER_BYTES {
                return Err(format!(
                    "Image '{raw_name}' is too large to transcode ({}).",
                    format_bytes(meta.len())
                ));
            }
            let raw =
                std::fs::read(path).map_err(|err| format!("Could not read '{raw_name}': {err}"))?;
            let src_fmt = if ext == "bmp" {
                image::ImageFormat::Bmp
            } else {
                image::ImageFormat::Tiff
            };
            let (png, width, height) = transcode_to_png(&raw, src_fmt)?;
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("image");
            let png_name = format!("{stem}.png");
            let detail = Some(SharedString::from(format_bytes(png.len() as u64)));
            let gpui_image = Arc::new(Image::from_bytes(ImageFormat::Png, png.clone()));
            Ok((
                png_name,
                AttachmentPayload::Bytes {
                    data: png,
                    extension: "png",
                },
                AttachmentPreview::image(gpui_image, width, height, detail),
            ))
        }
        "png" | "jpg" | "jpeg" | "gif" | "webp" => {
            if meta.len() > MAX_IMAGE_BYTES {
                return Err(format!(
                    "Image '{raw_name}' exceeds the 3 MiB limit ({}).",
                    format_bytes(meta.len())
                ));
            }
            let bytes =
                std::fs::read(path).map_err(|err| format!("Could not read '{raw_name}': {err}"))?;
            let (gpui_fmt, img_fmt) = match ext.as_str() {
                "png" => (ImageFormat::Png, image::ImageFormat::Png),
                "jpg" | "jpeg" => (ImageFormat::Jpeg, image::ImageFormat::Jpeg),
                "gif" => (ImageFormat::Gif, image::ImageFormat::Gif),
                "webp" => (ImageFormat::Webp, image::ImageFormat::WebP),
                _ => unreachable!(),
            };
            let (width, height) = image_dimensions(&bytes, img_fmt);
            let detail = Some(SharedString::from(format_bytes(meta.len())));
            let gpui_image = Arc::new(Image::from_bytes(gpui_fmt, bytes));
            Ok((
                raw_name.to_owned(),
                AttachmentPayload::File(path.to_path_buf()),
                AttachmentPreview::image(gpui_image, width, height, detail),
            ))
        }
        _ => {
            if meta.len() > MAX_FILE_BYTES {
                return Err(format!(
                    "File '{raw_name}' exceeds the 1 MiB limit ({}).",
                    format_bytes(meta.len())
                ));
            }
            let detail = Some(SharedString::from(format_bytes(meta.len())));
            Ok((
                raw_name.to_owned(),
                AttachmentPayload::File(path.to_path_buf()),
                AttachmentPreview::file(detail),
            ))
        }
    }
}

pub(super) fn transcode_to_png(
    bytes: &[u8],
    source_format: image::ImageFormat,
) -> Result<(Vec<u8>, u32, u32), String> {
    if bytes.len() as u64 > MAX_RAW_RASTER_BYTES {
        return Err(format!(
            "Clipboard image is too large to decode ({}).",
            format_bytes(bytes.len() as u64)
        ));
    }
    let decoded = image::load_from_memory_with_format(bytes, source_format)
        .map_err(|err| format!("Could not decode clipboard image: {err}"))?;
    let width = decoded.width();
    let height = decoded.height();
    let mut png = Vec::new();
    decoded
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|err| format!("Could not encode clipboard image as PNG: {err}"))?;
    if png.len() as u64 > MAX_IMAGE_BYTES {
        return Err(format!(
            "Image exceeds the 3 MiB limit after PNG encoding ({}).",
            format_bytes(png.len() as u64)
        ));
    }
    Ok((png, width, height))
}

fn image_dimensions(bytes: &[u8], format: image::ImageFormat) -> (u32, u32) {
    image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .unwrap_or((0, 0))
}

fn sanitize_filename(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '-' | '_') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('.');
    if trimmed.is_empty() {
        "attachment".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn unique_staged_name(
    id: u64,
    stamp: u128,
    raw_name: &str,
    forced_extension: Option<&str>,
    dir: &Path,
) -> String {
    let clean = sanitize_filename(raw_name);
    let candidate = match forced_extension {
        Some(ext) if !clean.to_ascii_lowercase().ends_with(&format!(".{ext}")) => {
            format!("{stamp}-{id}-{clean}.{ext}")
        }
        _ => format!("{stamp}-{id}-{clean}"),
    };
    if !dir.join(&candidate).exists() {
        return candidate;
    }
    let mut suffix = 1u64;
    loop {
        let retry = format!("{suffix}-{candidate}");
        if !dir.join(&retry).exists() {
            return retry;
        }
        suffix += 1;
    }
}

fn slash_path(path: &Path) -> String {
    path.components()
        .filter_map(|comp| match comp {
            std::path::Component::Normal(seg) => seg.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KiB", bytes.div_ceil(1024))
    } else {
        format!("{bytes} B")
    }
}

/// Applies clipboard image/file entries into `bucket`, syncing `composer` and reporting errors inline.
fn apply_clipboard_to_bucket(
    bucket: &mut PendingComposerAttachments,
    composer: &Entity<Composer>,
    cx: &mut gpui::App,
) {
    let Some(item) = cx.read_from_clipboard() else {
        composer.update(cx, |composer, cx| {
            composer.set_error(
                Some(SharedString::from(
                    "Clipboard does not contain an image or file.",
                )),
                cx,
            );
        });
        return;
    };
    let mut image_entry = None;
    let mut file_paths = Vec::new();
    for entry in item.entries() {
        match entry {
            ClipboardEntry::Image(image) if image_entry.is_none() => {
                image_entry = Some(image.clone());
            }
            ClipboardEntry::ExternalPaths(paths) => {
                file_paths.extend(paths.0.iter().cloned());
            }
            _ => {}
        }
    }
    let outcome = if let Some(image) = image_entry {
        bucket.add_clipboard_image(&image)
    } else if !file_paths.is_empty() {
        bucket.add_paths(&file_paths)
    } else {
        Err("Clipboard does not contain an image or file.".to_owned())
    };
    bucket.sync_to_composer(composer, cx);
    composer.update(cx, |composer, cx| match outcome {
        Ok(()) => composer.set_error(None, cx),
        Err(reason) => composer.set_error(Some(SharedString::from(reason)), cx),
    });
}

impl Shell {
    /// Takes and clears pending start attachments for `workspace` (or `HOME_START`).
    pub(super) fn take_pending_start_attachments(
        &mut self,
        workspace: &str,
    ) -> Vec<PendingAttachment> {
        self.pending_start_attachments.take(workspace)
    }

    /// Restores pending start attachments for `workspace` after a failed/refused start call.
    pub(super) fn restore_pending_start_attachments(
        &mut self,
        workspace: &str,
        items: Vec<PendingAttachment>,
        composer: &Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let bucket = self.pending_start_attachments.entry_mut(workspace);
        bucket.restore(items);
        bucket.sync_to_composer(composer, cx);
        cx.notify();
    }

    /// Stages `items` into `<workspace_root>/.massorca/attachments/` and returns workspace-relative paths.
    pub(super) fn stage_pending_attachments_into(
        items: &[PendingAttachment],
        workspace_root: &Path,
    ) -> Result<Vec<String>, String> {
        stage_attachments_into(items, workspace_root)
    }

    pub(super) fn workspace_root_for_id(
        &self,
        workspace_id: &str,
        cx: &gpui::App,
    ) -> Option<PathBuf> {
        self.store
            .read(cx)
            .state()
            .workspace(workspace_id)
            .map(|ws| PathBuf::from(&ws.path))
    }

    pub(super) fn workspace_root_for_session(
        &self,
        session_id: &str,
        cx: &gpui::App,
    ) -> Option<PathBuf> {
        let state = self.store.read(cx).state();
        let session = state.agents.iter().find(|s| s.id == session_id)?;
        state
            .workspace(&session.workspace_id)
            .map(|ws| PathBuf::from(&ws.path))
    }

    pub(super) fn attach_start_files(
        &mut self,
        workspace: &str,
        composer: Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files".into()),
        };
        let rx = cx.prompt_for_paths(options);
        let workspace = workspace.to_owned();
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = shell.update(cx, |shell, cx| {
                shell.attach_start_paths(&workspace, &paths, &composer, cx);
            });
        })
        .detach();
    }

    pub(super) fn attach_start_clipboard(
        &mut self,
        workspace: &str,
        composer: &Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let bucket = self.pending_start_attachments.entry_mut(workspace);
        apply_clipboard_to_bucket(bucket, composer, cx);
        cx.notify();
    }

    pub(super) fn attach_start_paths(
        &mut self,
        workspace: &str,
        paths: &[PathBuf],
        composer: &Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let bucket = self.pending_start_attachments.entry_mut(workspace);
        let outcome = bucket.add_paths(paths);
        bucket.sync_to_composer(composer, cx);
        composer.update(cx, |composer, cx| match outcome {
            Ok(()) => composer.set_error(None, cx),
            Err(reason) => composer.set_error(Some(SharedString::from(reason)), cx),
        });
        cx.notify();
    }

    pub(super) fn remove_start_attachment(
        &mut self,
        workspace: &str,
        id: u64,
        composer: &Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let bucket = self.pending_start_attachments.entry_mut(workspace);
        if bucket.remove(id) {
            bucket.sync_to_composer(composer, cx);
            cx.notify();
        }
    }

    pub(super) fn attach_bucket_files(
        &mut self,
        bucket: std::rc::Rc<std::cell::RefCell<PendingComposerAttachments>>,
        composer: Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let options = PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files".into()),
        };
        let rx = cx.prompt_for_paths(options);
        let shell = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let Ok(Ok(Some(paths))) = rx.await else {
                return;
            };
            let _ = shell.update(cx, |_, cx| {
                let mut guard = bucket.borrow_mut();
                let outcome = guard.add_paths(&paths);
                guard.sync_to_composer(&composer, cx);
                composer.update(cx, |composer, cx| match outcome {
                    Ok(()) => composer.set_error(None, cx),
                    Err(reason) => composer.set_error(Some(SharedString::from(reason)), cx),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn attach_bucket_clipboard(
        bucket: &std::rc::Rc<std::cell::RefCell<PendingComposerAttachments>>,
        composer: &Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let mut guard = bucket.borrow_mut();
        apply_clipboard_to_bucket(&mut guard, composer, cx);
        cx.notify();
    }

    pub(super) fn attach_bucket_paths(
        bucket: &std::rc::Rc<std::cell::RefCell<PendingComposerAttachments>>,
        paths: &[PathBuf],
        composer: &Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let mut guard = bucket.borrow_mut();
        let outcome = guard.add_paths(paths);
        guard.sync_to_composer(composer, cx);
        composer.update(cx, |composer, cx| match outcome {
            Ok(()) => composer.set_error(None, cx),
            Err(reason) => composer.set_error(Some(SharedString::from(reason)), cx),
        });
        cx.notify();
    }

    pub(super) fn remove_bucket_attachment(
        bucket: &std::rc::Rc<std::cell::RefCell<PendingComposerAttachments>>,
        id: u64,
        composer: &Entity<Composer>,
        cx: &mut Context<Self>,
    ) {
        let mut guard = bucket.borrow_mut();
        if guard.remove(id) {
            guard.sync_to_composer(composer, cx);
            cx.notify();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    fn tiny_rgba_image_bytes(format: image::ImageFormat, width: u32, height: u32) -> Vec<u8> {
        let img = ImageBuffer::from_fn(width, height, |x, y| {
            Rgba([((x * 37) % 256) as u8, ((y * 73) % 256) as u8, 128, 255])
        });
        let dynamic = image::DynamicImage::ImageRgba8(img);
        let mut out = Vec::new();
        dynamic
            .write_to(&mut Cursor::new(&mut out), format)
            .expect("encode test image");
        out
    }

    #[test]
    fn windows_bmp_and_tiff_clipboard_images_transcode_to_png_under_cap() {
        for (gpui_fmt, img_fmt) in [
            (ImageFormat::Bmp, image::ImageFormat::Bmp),
            (ImageFormat::Tiff, image::ImageFormat::Tiff),
        ] {
            let raw = tiny_rgba_image_bytes(img_fmt, 16, 12);
            let gpui_image = Image::from_bytes(gpui_fmt, raw);
            let mut bucket = PendingComposerAttachments::default();
            bucket
                .add_clipboard_image(&gpui_image)
                .expect("bmp/tiff transcodes to png");
            assert_eq!(bucket.items().len(), 1);
            let item = &bucket.items()[0];
            assert!(item.name.ends_with(".png"));
            assert_eq!(item.preview.width, 16);
            assert_eq!(item.preview.height, 12);
            match &item.payload {
                AttachmentPayload::Bytes { data, extension } => {
                    assert_eq!(*extension, "png");
                    assert_eq!(
                        image::guess_format(data).expect("valid png"),
                        image::ImageFormat::Png
                    );
                    assert!(data.len() as u64 <= MAX_IMAGE_BYTES);
                }
                other => panic!("expected bytes payload, got {other:?}"),
            }
        }
    }

    #[test]
    fn transcode_enforces_three_mib_cap_after_png_encoding() {
        // An image with high-entropy noise larger than 3 MiB after PNG compression fails cleanly.
        let mut noise = ImageBuffer::new(1500, 1500);
        let mut state = 0x1234_5678_9abc_def0_u64;
        for pixel in noise.pixels_mut() {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            let r = (state >> 56) as u8;
            let g = (state >> 48) as u8;
            let b = (state >> 40) as u8;
            *pixel = Rgba([r, g, b, 255]);
        }
        let mut bmp = Vec::new();
        image::DynamicImage::ImageRgba8(noise)
            .write_to(&mut Cursor::new(&mut bmp), image::ImageFormat::Bmp)
            .expect("encode noise bmp");
        let err = transcode_to_png(&bmp, image::ImageFormat::Bmp)
            .expect_err("over-3-mib png must be rejected");
        assert!(err.contains("3 MiB"), "unexpected error: {err}");
    }

    #[test]
    fn staging_copies_external_files_and_pasted_pngs_into_workspace_dot_massorca_attachments() {
        let workspace = tempfile::tempdir().expect("workspace tempdir");
        let external = tempfile::tempdir().expect("external tempdir");

        let external_txt = external.path().join("notes.txt");
        std::fs::write(&external_txt, b"hello attachment").expect("write external txt");

        let inside_file = workspace.path().join("src").join("lib.rs");
        std::fs::create_dir_all(inside_file.parent().unwrap()).expect("mkdir src");
        std::fs::write(&inside_file, b"pub fn hi() {}").expect("write inside file");

        let bmp_bytes = tiny_rgba_image_bytes(image::ImageFormat::Bmp, 8, 8);
        let gpui_bmp = Image::from_bytes(ImageFormat::Bmp, bmp_bytes);

        let mut bucket = PendingComposerAttachments::default();
        bucket
            .add_paths(&[external_txt, inside_file])
            .expect("add external and internal files");
        bucket
            .add_clipboard_image(&gpui_bmp)
            .expect("add clipboard bmp");

        let staged = stage_attachments_into(bucket.items(), workspace.path())
            .expect("stage attachments into workspace");
        assert_eq!(staged.len(), 3);
        assert!(staged[0].starts_with(".massorca/attachments/"));
        assert!(staged[0].ends_with("notes.txt"));
        assert_eq!(staged[1], "src/lib.rs");
        assert!(staged[2].starts_with(".massorca/attachments/"));
        assert!(staged[2].ends_with(".png"));

        let staged_png = workspace.path().join(&staged[2]);
        let disk_bytes = std::fs::read(&staged_png).expect("read staged png");
        assert_eq!(
            image::guess_format(&disk_bytes).expect("valid png on disk"),
            image::ImageFormat::Png
        );
    }

    #[test]
    fn pending_start_attachments_take_and_restore_preserves_order_and_in_flight_additions() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = dir.path().join("first.txt");
        let second = dir.path().join("second.txt");
        std::fs::write(&first, b"one").expect("write first");
        std::fs::write(&second, b"two").expect("write second");

        let mut pending = PendingStartAttachments::default();
        pending
            .entry_mut("home")
            .add_paths(&[first])
            .expect("add first");
        let taken = pending.take("home");
        assert_eq!(taken.len(), 1);
        assert!(pending.entry_mut("home").is_empty());

        pending
            .entry_mut("home")
            .add_paths(&[second])
            .expect("add second while in flight");
        pending.entry_mut("home").restore(taken);

        let names: Vec<&str> = pending
            .entry_mut("home")
            .items()
            .iter()
            .map(|item| item.name.as_str())
            .collect();
        assert_eq!(names, vec!["first.txt", "second.txt"]);
    }
}
