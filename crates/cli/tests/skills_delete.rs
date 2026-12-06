//! End-to-end CLI tests for `massorca skills delete-preview|delete|trash` (SKL-14).

mod harness;

use std::fs;
use std::path::Path;

use harness::Sandbox;
use massorca_server::SKILL_HOME_ENV;
use serde_json::Value;

fn write_skill(base: &Path, relative: &str, name: &str) {
    let dir = base.join(relative);
    fs::create_dir_all(&dir).expect("create skill dir");
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {name} skill.\n---\n"),
    )
    .expect("write SKILL.md");
}

fn id_named(sandbox: &Sandbox, name: &str) -> String {
    let listed = sandbox.json_ok("default", &["skills", "installed"]);
    listed["skills"]
        .as_array()
        .expect("skills array")
        .iter()
        .find(|s| s["name"] == name)
        .unwrap_or_else(|| panic!("skill {name} missing in {listed}"))["id"]
        .as_str()
        .expect("skill id")
        .to_owned()
}

#[test]
fn preview_delete_guard_restore_and_manual_purge_round_trip() {
    let sandbox = Sandbox::new();
    let user_home = sandbox.home().join("user-home");
    write_skill(&user_home, ".claude/skills/notes", "notes");
    sandbox.set_env(SKILL_HOME_ENV, &user_home.to_string_lossy());
    let id = id_named(&sandbox, "notes");

    let preview = sandbox.json_ok("default", &["skills", "delete-preview", &id]);
    assert_eq!(preview["entries"][0]["eligible"], true, "{preview}");
    let token = preview["guard_token"].as_str().expect("guard").to_owned();

    // Missing --yes, wrong guard, and modified content after preview all fail closed.
    sandbox
        .run("default", &["skills", "delete", &id, "--guard", &token])
        .failure();
    sandbox
        .run(
            "default",
            &["skills", "delete", &id, "--guard", "wrong", "--yes"],
        )
        .failure();
    fs::write(user_home.join(".claude/skills/notes/extra.txt"), "changed").expect("modify");
    sandbox
        .run(
            "default",
            &["skills", "delete", &id, "--guard", &token, "--yes"],
        )
        .failure();
    assert!(user_home.join(".claude/skills/notes/SKILL.md").is_file());

    let preview = sandbox.json_ok("default", &["skills", "delete-preview", &id]);
    let token = preview["guard_token"]
        .as_str()
        .expect("fresh guard")
        .to_owned();
    let deleted = sandbox.json_ok(
        "default",
        &["skills", "delete", &id, "--guard", &token, "--yes"],
    );
    assert_eq!(deleted["entries"][0]["status"], "deleted", "{deleted}");
    let trash_id = deleted["entries"][0]["trash_id"]
        .as_str()
        .expect("trash_id")
        .to_owned();
    assert!(!user_home.join(".claude/skills/notes").exists());

    let trash = sandbox.json_ok("default", &["skills", "trash", "list"]);
    assert_eq!(
        trash["entries"].as_array().map(Vec::len),
        Some(1),
        "{trash}"
    );
    assert_eq!(trash["entries"][0]["trash_id"], trash_id);

    let restored = sandbox.json_ok("default", &["skills", "trash", "restore", &trash_id]);
    assert_eq!(restored["name"], "notes", "{restored}");
    assert!(user_home.join(".claude/skills/notes/SKILL.md").is_file());

    let preview = sandbox.json_ok("default", &["skills", "delete-preview", &id]);
    let token = preview["guard_token"].as_str().expect("guard").to_owned();
    let deleted = sandbox.json_ok(
        "default",
        &["skills", "delete", &id, "--guard", &token, "--yes"],
    );
    let trash_id = deleted["entries"][0]["trash_id"]
        .as_str()
        .expect("trash_id")
        .to_owned();
    let purged = sandbox.json_ok("default", &["skills", "trash", "purge", &trash_id]);
    assert_eq!(
        purged["purged_ids"],
        Value::Array(vec![Value::String(trash_id)])
    );
    let trash = sandbox.json_ok("default", &["skills", "trash", "list"]);
    assert_eq!(trash["entries"].as_array().map(Vec::len), Some(0));
}

#[test]
fn refuses_bundled_and_plugin_roots_and_isolates_batch_skips() {
    let sandbox = Sandbox::new();
    let user_home = sandbox.home().join("user-home");
    write_skill(&user_home, ".claude/skills/local-ok", "local-ok");
    write_skill(&user_home, ".codex/skills/.system/sys-skill", "sys-skill");
    write_skill(&user_home, ".codex/plugins/cache/plug-skill", "plug-skill");
    sandbox.set_env(SKILL_HOME_ENV, &user_home.to_string_lossy());

    let ok_id = id_named(&sandbox, "local-ok");
    let sys_id = id_named(&sandbox, "sys-skill");
    let plug_id = id_named(&sandbox, "plug-skill");

    let blocked = sandbox.json_ok("default", &["skills", "delete-preview", &sys_id, &plug_id]);
    assert!(blocked["guard_token"].is_null(), "{blocked}");
    assert_eq!(blocked["entries"][0]["block_reason"], "bundled");
    assert_eq!(blocked["entries"][1]["block_reason"], "plugin");

    let mixed = sandbox.json_ok("default", &["skills", "delete-preview", &ok_id, &sys_id]);
    let token = mixed["guard_token"].as_str().expect("guard").to_owned();
    let res = sandbox.json_ok(
        "default",
        &[
            "skills", "delete", &ok_id, &sys_id, "--guard", &token, "--yes",
        ],
    );
    assert_eq!(res["entries"][0]["status"], "deleted", "{res}");
    assert_eq!(res["entries"][1]["status"], "skipped", "{res}");
    assert!(
        user_home
            .join(".codex/skills/.system/sys-skill/SKILL.md")
            .is_file()
    );
}
