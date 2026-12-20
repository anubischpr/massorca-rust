//! Element tests of a sent message's attachment chips in a chat session's transcript: an image found on this machine
//! opens in the floating preview, which Escape closes; any other file opens in the Work panel's editor.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use massorca_protocol::methods::chat::{
    ChatCursor, ChatEvent, ChatItem, ChatItemBody, ChatSnapshot,
};
use massorca_protocol::methods::files::FileRead;

use super::session_view_tests::{chat_s1, draw, kind, session_rig};
use crate::service::fixtures::workspace;
use crate::service::{Command, FileCommand, StoreUpdate};

/// A 1x1 PNG.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0x50,
    0x0F, 0x00, 0x04, 0x85, 0x01, 0x80, 0x84, 0xA9, 0x8C, 0x21, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let center = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("no element with selector {selector}"))
        .center();
    cx.simulate_click(center, Modifiers::default());
    cx.run_until_parked();
    draw(cx);
}

#[gpui::test]
fn an_image_chip_opens_the_preview_and_a_file_chip_opens_the_editor(cx: &mut TestAppContext) {
    // The workspace lives in a temp folder, so the staged files are real files on this machine.
    let root = tempfile::tempdir().expect("temp workspace");
    let staged = root.path().join(".massorca").join("attachments");
    std::fs::create_dir_all(&staged).expect("staging folder");
    std::fs::write(staged.join("1766150000000-0-screen.png"), TINY_PNG).expect("image");
    std::fs::write(staged.join("1766150000000-1-notes.txt"), b"notes\n").expect("text");

    let (mut rig, cx) = session_rig(cx, vec![kind(true)], vec![chat_s1(false)]);
    let mut local = workspace("w1", "p1", "fix-login", 1);
    local.path = root.path().to_string_lossy().into_owned();
    rig.updates
        .send(StoreUpdate::WorkspaceChanged(local))
        .expect("store listens");
    rig.updates
        .send(StoreUpdate::Chat {
            session: "s1".to_owned(),
            event: ChatEvent::Snapshot(Box::new(ChatSnapshot {
                cursor: ChatCursor {
                    seq: 1,
                    ..crate::service::fixtures::base_chat_cursor()
                },
                items: vec![ChatItem {
                    id: "u1".to_owned(),
                    position: 1,
                    seq: 1,
                    body: ChatItemBody::UserMessage {
                        text:
                            "What is wrong? @file:.massorca/attachments/1766150000000-0-screen.png \
                               @file:.massorca/attachments/1766150000000-1-notes.txt"
                                .to_owned(),
                        reply_to: None,
                        annotations: Vec::new(),
                    },
                    ..crate::service::fixtures::base_chat_item()
                }],
                ..crate::service::fixtures::base_chat_snapshot()
            })),
        })
        .expect("store listens");
    cx.run_until_parked();
    draw(cx);
    assert!(
        cx.debug_bounds("transcript-attachment-thumb-u1-0")
            .is_some()
    );
    assert!(
        cx.debug_bounds("transcript-attachment-thumb-u1-1")
            .is_none()
    );

    // The image opens in the floating preview, titled with its name, and Escape closes it.
    while rig.script.next().is_some() {}
    click(cx, "transcript-attachment-u1-0");
    assert!(cx.debug_bounds("image-preview-dialog").is_some());
    assert!(cx.debug_bounds("image-preview-image").is_some());
    let opener = rig.shell.read_with(cx, |shell, _| {
        let open = shell.attachment_preview.as_ref().expect("preview open");
        assert_eq!(open.title.as_ref(), "screen.png");
        open.opener.clone()
    });
    let opener = opener.expect("something had focus when the chip was clicked");
    assert!(
        !cx.update(|window, _| opener.is_focused(window)),
        "focus moves into the preview"
    );
    assert!(
        rig.script.next().is_none(),
        "a local image is not read through the service"
    );
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("image-preview-dialog").is_none());
    rig.shell.read_with(cx, |shell, _| {
        assert!(shell.attachment_preview.is_none());
    });
    assert!(
        cx.update(|window, _| opener.is_focused(window)),
        "focus returns to what had it before the preview opened"
    );

    // Any other file opens in the Work panel's editor, as a file pill does.
    click(cx, "transcript-attachment-u1-1");
    assert!(cx.debug_bounds("image-preview-dialog").is_none());
    let mut read_call = None;
    while let Some(cmd) = rig.script.next() {
        if let Command::Files(FileCommand::Read { params, reply }) = cmd {
            read_call = Some((params, reply));
            break;
        }
    }
    let (params, reply) = read_call.expect("clicking a file chip calls file.read");
    assert_eq!(params.workspace, "w1");
    assert_eq!(
        params.path,
        ".massorca/attachments/1766150000000-1-notes.txt"
    );
    let _ = reply.send(Ok(FileRead {
        path: params.path.clone(),
        size: 6,
        offset: 0,
        content_base64: Some(STANDARD.encode("notes\n")),
        binary: false,
        too_large: false,
    }));
    cx.run_until_parked();
    rig.shell.read_with(cx, |shell, _| {
        let tabs = shell.editor_tabs_for_workspace("w1");
        assert_eq!(tabs.len(), 1);
        assert_eq!(
            tabs[0].rel_path,
            ".massorca/attachments/1766150000000-1-notes.txt"
        );
    });
}

#[gpui::test]
fn an_image_not_on_this_machine_opens_in_the_editor(cx: &mut TestAppContext) {
    // The fixture workspace path does not exist here, as for a session on another host.
    let (mut rig, cx) = session_rig(cx, vec![kind(true)], vec![chat_s1(false)]);
    while rig.script.next().is_some() {}
    cx.update(|window, cx| {
        rig.shell.update(cx, |shell, cx| {
            shell.answer_transcript(
                "s1",
                massorca_ui::components::transcript::TranscriptAction::OpenAttachment {
                    message_id: "u1".into(),
                    path: ".massorca/attachments/17-0-remote.png".into(),
                },
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();
    draw(cx);
    assert!(cx.debug_bounds("image-preview-dialog").is_none());
    let mut read_path = None;
    while let Some(cmd) = rig.script.next() {
        if let Command::Files(FileCommand::Read { params, .. }) = cmd {
            read_path = Some(params.path);
            break;
        }
    }
    assert_eq!(
        read_path.as_deref(),
        Some(".massorca/attachments/17-0-remote.png")
    );
}
