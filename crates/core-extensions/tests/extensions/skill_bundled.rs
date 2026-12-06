//! Bundled skills (SKL-04) through their public API: the skill MassOrca ships is placed through the placement path into a fake
//! home, its record says which build's text is there, and a refresh brings an outdated copy to this build.

use std::fs;
use std::path::{Path, PathBuf};

use massorca_core_extensions::skills::{
    BundledState, COMMANDS_MARKER, PlacementAgent, PlacementError, PlacementStore, SkillSource,
    SkillSourceKind, Topology, bundled_status, detected_agents, find_bundled, install_bundled,
    managed_placements, place_skill, refresh_bundled, render_skill, set_command_reference,
    unplace_skill,
};
use tempfile::TempDir;

struct Fixture {
    _temp: TempDir,
    home: PathBuf,
    staging: PathBuf,
    store: PlacementStore,
}

fn fixture() -> Fixture {
    set_command_reference(REFERENCE);
    let temp = TempDir::new().expect("a temporary folder");
    let home = temp.path().join("home");
    fs::create_dir_all(&home).expect("the fake home");
    let profile = temp.path().join("profile").join("skills");
    Fixture {
        staging: profile.join("bundled"),
        store: PlacementStore::new(profile.join("placements.json")),
        home,
        _temp: temp,
    }
}

fn massorca() -> &'static massorca_core_extensions::skills::BundledSkill {
    find_bundled("massorca").expect("MassOrca ships the massorca skill")
}

fn agent_folder(home: &Path, relative: &str) {
    fs::create_dir_all(home.join(relative)).expect("the agent's skill folder");
}

/// Places the skill the way an older MassOrca build did: its text, for the Claude folder, through the placement path.
fn place_older_build(fixture: &Fixture) {
    let older = fixture._temp.path().join("older-build").join("massorca");
    fs::create_dir_all(&older).expect("the older build's folder");
    fs::write(
        older.join("SKILL.md"),
        "---\nname: massorca\ndescription: An older build.\n---\nOld text\n",
    )
    .expect("the older build's skill");
    place_skill(
        &fixture.home,
        &fixture.store,
        &older,
        &[PlacementAgent::Claude],
    )
    .expect("the older build placed it");
}

#[test]
fn the_skill_ships_a_front_matter_that_names_it() {
    let skill = massorca();
    assert_eq!(skill.text().lines().next(), Some("---"));
    assert_eq!(skill.text().lines().nth(1), Some("name: massorca"));
    assert!(
        skill
            .description()
            .starts_with("Runs and controls MassOrca")
    );
}

#[test]
fn before_any_install_the_skill_is_not_placed() {
    let fixture = fixture();
    let status = bundled_status(&fixture.home, &fixture.store, massorca()).expect("the status");
    assert_eq!(status.state, BundledState::NotPlaced);
    assert!(status.agents.is_empty());
}

#[test]
fn installing_writes_the_embedded_text_into_the_canonical_copy_and_records_its_digest() {
    let fixture = fixture();
    agent_folder(&fixture.home, ".claude/skills");
    let report = install_bundled(
        &fixture.home,
        &fixture.store,
        &fixture.staging,
        massorca(),
        &[PlacementAgent::Claude],
    )
    .expect("installed");

    let canonical = fixture.home.join(".agents/skills/massorca/SKILL.md");
    assert_eq!(
        fs::read_to_string(&canonical).expect("the canonical copy"),
        massorca().text()
    );
    assert_eq!(report.agents.len(), 1);
    let status = bundled_status(&fixture.home, &fixture.store, massorca()).expect("the status");
    assert_eq!(status.state, BundledState::Current);
    assert_eq!(status.agents, vec![PlacementAgent::Claude]);
}

#[test]
fn every_chosen_agent_folder_reads_the_skill() {
    let fixture = fixture();
    agent_folder(&fixture.home, ".claude/skills");
    agent_folder(&fixture.home, ".cursor/skills");
    install_bundled(
        &fixture.home,
        &fixture.store,
        &fixture.staging,
        massorca(),
        &[
            PlacementAgent::Claude,
            PlacementAgent::Cursor,
            PlacementAgent::Codex,
        ],
    )
    .expect("installed");

    for folder in [".claude/skills", ".cursor/skills"] {
        let skill_file = fixture.home.join(folder).join("massorca/SKILL.md");
        assert_eq!(
            fs::read_to_string(&skill_file).expect("the agent folder reads the skill"),
            massorca().text(),
            "{folder}"
        );
    }
    let record = managed_placements(&fixture.home, &fixture.store).expect("the record");
    let claude = record[0]
        .agents
        .iter()
        .find(|row| row.agent == PlacementAgent::Claude)
        .expect("a claude row");
    assert_eq!(claude.topology, Topology::Alias);
}

#[test]
fn a_user_owned_skill_of_the_same_name_refuses_the_install_and_is_kept() {
    let fixture = fixture();
    agent_folder(&fixture.home, ".agents/skills/massorca");
    let mine = fixture.home.join(".agents/skills/massorca/SKILL.md");
    fs::write(&mine, "my own skill").expect("the user's skill");

    let error = install_bundled(
        &fixture.home,
        &fixture.store,
        &fixture.staging,
        massorca(),
        &[PlacementAgent::Codex],
    )
    .expect_err("refused");

    assert!(matches!(error, PlacementError::NameTaken(..)), "{error:?}");
    assert_eq!(fs::read_to_string(&mine).expect("kept"), "my own skill");
}

#[test]
fn refresh_brings_an_outdated_copy_to_this_build_for_the_same_agents() {
    let fixture = fixture();
    agent_folder(&fixture.home, ".claude/skills");
    place_older_build(&fixture);
    assert_eq!(
        bundled_status(&fixture.home, &fixture.store, massorca())
            .expect("status")
            .state,
        BundledState::Outdated
    );

    refresh_bundled(&fixture.home, &fixture.store, &fixture.staging, massorca())
        .expect("refreshed");

    let status = bundled_status(&fixture.home, &fixture.store, massorca()).expect("status");
    assert_eq!(status.state, BundledState::Current);
    assert_eq!(status.agents, vec![PlacementAgent::Claude]);
    assert_eq!(
        fs::read_to_string(fixture.home.join(".claude/skills/massorca/SKILL.md"))
            .expect("the folder reads the skill again"),
        massorca().text()
    );
}

#[test]
fn refresh_keeps_a_copy_the_person_changed_and_places_nothing_new() {
    let fixture = fixture();
    agent_folder(&fixture.home, ".claude/skills");
    place_older_build(&fixture);
    let canonical = fixture.home.join(".agents/skills/massorca/SKILL.md");
    fs::write(&canonical, "edited by the person").expect("the change");

    let removal = refresh_bundled(&fixture.home, &fixture.store, &fixture.staging, massorca())
        .expect("answered");

    assert_eq!(
        fs::read_to_string(&canonical).expect("kept"),
        "edited by the person"
    );
    assert!(!fixture.home.join(".claude/skills/massorca").exists());
    assert_eq!(removal.agents.len(), 1);
    assert_eq!(
        bundled_status(&fixture.home, &fixture.store, massorca())
            .expect("status")
            .state,
        BundledState::Outdated
    );
}

#[test]
fn refresh_of_a_skill_that_was_never_placed_is_refused() {
    let fixture = fixture();
    let error = refresh_bundled(&fixture.home, &fixture.store, &fixture.staging, massorca())
        .expect_err("refused");
    assert!(matches!(error, PlacementError::NotPlaced(name) if name == "massorca"));
}

#[test]
fn unplacing_the_bundled_skill_removes_its_copies() {
    let fixture = fixture();
    agent_folder(&fixture.home, ".claude/skills");
    install_bundled(
        &fixture.home,
        &fixture.store,
        &fixture.staging,
        massorca(),
        &[PlacementAgent::Claude],
    )
    .expect("installed");

    unplace_skill(&fixture.home, &fixture.store, "massorca", &[]).expect("removed");

    assert!(!fixture.home.join(".claude/skills/massorca").exists());
    assert!(!fixture.home.join(".agents/skills/massorca").exists());
    assert_eq!(
        bundled_status(&fixture.home, &fixture.store, massorca())
            .expect("status")
            .state,
        BundledState::NotPlaced
    );
}

#[test]
fn only_agent_roots_that_exist_count_as_enabled() {
    let source = |owner: &str, exists: bool| SkillSource {
        id: format!("{owner}-root"),
        label: owner.to_owned(),
        path: PathBuf::from(owner),
        source_kind: SkillSourceKind::Home,
        providers: Vec::new(),
        owner: Some(owner.to_owned()),
        exists,
        skipped_reason: None,
    };
    let sources = [
        source("claude", true),
        source("cursor", false),
        source("gemini", true),
        source("not-an-agent", true),
    ];

    assert_eq!(
        detected_agents(&sources),
        vec![PlacementAgent::Claude, PlacementAgent::Gemini]
    );
}

/// The command reference this test host renders the bundled skill with.
const REFERENCE: &str = "## Commands\n\n- `massorca example run`: Runs the example.\n";

/// The bundled text is the checked-in part with the host's command reference in place of its marker.
#[test]
fn the_bundled_text_puts_the_command_reference_where_the_checked_in_marker_is() {
    set_command_reference(REFERENCE);
    let skill = massorca();
    let hand_written = skill.hand_written();
    let (before, after) = hand_written
        .split_once(COMMANDS_MARKER)
        .expect("the checked-in skill marks where the command reference goes");
    let expected = format!(
        "{before}{REFERENCE}{}",
        after.strip_prefix('\n').unwrap_or(after)
    );
    assert_eq!(render_skill(hand_written, REFERENCE), expected);
    assert_eq!(skill.text(), expected);
}

/// A copy placed under another build's commands is outdated: its digest is of other text.
#[test]
fn a_copy_placed_under_other_commands_is_outdated_until_it_is_refreshed() {
    set_command_reference(REFERENCE);
    let fixture = fixture();
    let other = render_skill(
        massorca().hand_written(),
        "## Commands\n\n- `massorca other run`: Runs another build's command.\n",
    );
    let folder = fixture._temp.path().join("other-build").join("massorca");
    fs::create_dir_all(&folder).expect("the other build's folder");
    fs::write(folder.join("SKILL.md"), other).expect("the other build's skill");
    place_skill(
        &fixture.home,
        &fixture.store,
        &folder,
        &[PlacementAgent::Claude],
    )
    .expect("the other build placed it");
    let status = bundled_status(&fixture.home, &fixture.store, massorca()).expect("the status");
    assert_eq!(status.state, BundledState::Outdated);
}

/// The brand mark the massorca skill's icon is drawn from (design ruling A111).
const BRAND_LOGO: &str = include_str!("../../../ui/assets/brand/massorca-logo.svg");

#[test]
fn the_massorca_skill_icon_is_the_brand_mark_in_one_ink() {
    let icon = massorca().icon().expect("the massorca skill has an icon");
    assert_eq!(
        icon,
        BRAND_LOGO.replace("fill=\"#FF2E88\"", "fill=\"currentColor\""),
        "the icon is the brand mark with only its fill changed"
    );
    assert!(icon.contains("fill=\"currentColor\""));
    assert!(
        !icon.contains('#'),
        "no colour of its own is left, so the theme's text colour draws all of it"
    );
}
