//! The floating preview of an image sent with a chat message. A click on the message's attachment chip opens it when
//! the image is a file on this machine; anything else, or an image on another host, opens in the Work panel as a file
//! pill does.

use std::path::Path;
use std::sync::Arc;

use gpui::{AnyElement, Context, FocusHandle, IntoElement, SharedString, WeakEntity, Window};
use massorca_ui::components::image_preview_dialog::ImagePreviewDialog;

use super::Shell;
use super::transcript_rows::{attachment_display_name, local_image_file};

/// The preview on screen: the image's name and file, and what had focus before it opened.
#[derive(Debug)]
pub(super) struct AttachmentPreviewOpen {
    pub(super) title: SharedString,
    pub(super) file: Arc<Path>,
    pub(super) opener: Option<FocusHandle>,
}

/// The preview, while one is open.
pub(super) fn dialog(shell: &Shell, weak: &WeakEntity<Shell>) -> Option<AnyElement> {
    let open = shell.attachment_preview.as_ref()?;
    let close = weak.clone();
    Some(
        ImagePreviewDialog::new("attachment-preview", open.title.clone(), open.file.clone())
            .on_dismiss(move |window, cx| {
                let _ = close.update(cx, |shell, cx| shell.close_attachment_preview(window, cx));
            })
            .into_any_element(),
    )
}

impl Shell {
    /// Opens a file sent with a message of `session`: a local image in the preview, anything else in the Work panel.
    pub(super) fn open_transcript_attachment(
        &mut self,
        session: &str,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // A side-question session can be missing from the store; its tab knows the workspace.
        let root = match self.side_questions.workspace_of_session(session) {
            Some(workspace) => self.workspace_root_for_id(workspace, cx),
            None => self.workspace_root_for_session(session, cx),
        };
        match local_image_file(path, root.as_deref()) {
            Some(file) => {
                self.attachment_preview = Some(AttachmentPreviewOpen {
                    title: attachment_display_name(path).to_owned().into(),
                    file,
                    opener: window.focused(cx),
                });
                cx.notify();
            }
            None => self.open_transcript_file(session, path, None, cx),
        }
    }

    /// Closes the preview and gives focus back to what had it before.
    fn close_attachment_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(open) = self.attachment_preview.take() {
            if let Some(opener) = open.opener {
                window.focus(&opener, cx);
            }
            cx.notify();
        }
    }
}
