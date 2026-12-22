//! The item page data and its listed images.

use massorca_core_extensions::codes;
use massorca_core_extensions::item::ItemState;
use massorca_core_extensions::source::Source;
use serde_json::json;

use crate::fakes::FakeHost;
use crate::fixture::{agent_package, package_files, write_dir};
use crate::service::setup;

#[test]
fn a_catalogue_item_is_available_until_installed() {
    let s = setup(FakeHost::new().with_program("claude"));
    let catalogue = s.service.catalogue().expect("catalogue");
    assert_eq!(catalogue.len(), 7, "four agents and three tools");
    let claude = &catalogue[0];
    assert_eq!(claude.id, "massorca.claude");
    assert_eq!(claude.state, ItemState::Available);
    assert_eq!(claude.detected, Some(true));
    assert_eq!(claude.listing.category, "agents");
    assert_eq!(claude.listing.mention.as_deref(), Some("claude"));
    assert_eq!(claude.uninstall.offered_agent_homes, ["claude"]);
    assert_eq!(
        catalogue[1].detected,
        Some(false),
        "codex is not on this host"
    );

    s.install(&Source::Catalogue("massorca.claude".to_owned()), false)
        .expect("installs");
    s.service
        .set_enabled("massorca.claude", false)
        .expect("disables");
    let item = s.service.get("massorca.claude").expect("item");
    assert_eq!(item.state, ItemState::Disabled);
    assert!(item.installed.is_some());
    assert_eq!(s.service.list().expect("list").len(), 1);
    let error = s.service.get("acme.none").expect_err("unknown");
    assert_eq!(error.code(), codes::NOT_FOUND);
}

#[test]
fn an_installed_item_shows_its_danger_zone_and_serializes() {
    let s = setup(FakeHost::new());
    s.install(&Source::Catalogue("massorca.claude".to_owned()), true)
        .expect("installs");
    let item = s.service.get("massorca.claude").expect("item");
    assert_eq!(item.state, ItemState::Enabled);
    assert!(item.agents[0].cli_installed_by_package);
    assert_eq!(item.uninstall.cli_binaries, ["claude"]);
    assert_eq!(item.uninstall.connections, ["account"]);
    let value = serde_json::to_value(&item).expect("serializes");
    assert_eq!(value["state"], "enabled");
    assert_eq!(value["listing"]["banner"]["examples"][0]["text"], "@claude");
    assert!(value["risk"]["level"].is_string());
    assert_eq!(value["agents"][0]["cli"]["sourceChecked"], "2026-12-21");
    assert_eq!(
        value["agents"][0]["cli"]["updateSource"],
        json!({ "kind": "npm", "package": "@anthropic-ai/claude-code" })
    );
    assert!(
        value["agents"][0]["cli"].get("source_checked").is_none(),
        "CliSpec serializes sourceChecked in camelCase to match the wire protocol"
    );
}

#[test]
fn each_built_in_agent_lists_three_prompts_under_its_mention_and_its_colours() {
    let s = setup(FakeHost::new());
    let built_in: Vec<_> = s
        .service
        .catalogue()
        .expect("catalogue")
        .into_iter()
        .filter(|item| item.listing.category == "agents")
        .collect();
    assert_eq!(built_in.len(), 4);
    for item in built_in {
        let mention = item.listing.mention.clone().expect("a mention");
        let banner = item.listing.banner.as_ref().expect("a banner");
        assert_eq!(banner.examples.len(), 3, "{}", item.id);
        for example in &banner.examples {
            assert_eq!(example.kind, "mention", "{}", item.id);
            assert_eq!(
                example.text.as_deref(),
                Some(format!("@{mention}").as_str())
            );
            assert!(
                example.caption.starts_with(&format!("@{mention} ")),
                "{}: {}",
                item.id,
                example.caption
            );
        }
        assert!(
            (1..=2).contains(&banner.colors.len()),
            "{}: {:?}",
            item.id,
            banner.colors
        );
    }
}

#[test]
fn an_asset_is_served_only_when_the_listing_names_it() {
    let s = setup(FakeHost::new().with_program("kit"));
    let source = s.package_dir("kit", &agent_package("acme", "kit", "kit"));
    s.install(&source, false).expect("installs");
    assert_eq!(
        s.service.asset("acme.kit", "media/logo.svg").expect("logo"),
        b"<svg/>"
    );
    assert!(s.service.asset("acme.kit", "media/banner.png").is_ok());
    for unlisted in ["notes/private.txt", "extension.json", "../lock.json"] {
        let error = s.service.asset("acme.kit", unlisted).expect_err(unlisted);
        assert_eq!(error.code(), codes::ASSET_NOT_LISTED);
    }
}

#[test]
fn an_oversized_asset_is_refused() {
    let s = setup(FakeHost::new().with_program("kit"));
    let mut files = package_files(&agent_package("acme", "kit", "kit"));
    files.insert("media/logo.svg".to_owned(), vec![b' '; 1024 * 1024 + 1]);
    let dir = s.home.path().join("src").join("big");
    write_dir(&dir, &files);
    s.install(&Source::Dir(dir), false).expect("installs");
    let error = s
        .service
        .asset("acme.kit", "media/logo.svg")
        .expect_err("too large");
    assert_eq!(error.code(), codes::ASSET_TOO_LARGE);
}

#[test]
fn a_tampered_package_is_listed_with_its_problem_beside_the_others() {
    let s = setup(FakeHost::new());
    let kit = s.package_dir("kit", &agent_package("acme", "kit", "kit"));
    s.install(&kit, true).expect("kit installs");
    let other = s.package_dir("other", &agent_package("other", "other", "other"));
    s.install(&other, true).expect("other installs");
    let rel = s.lock_json().expect("lock")["packages"][0]["path"]
        .as_str()
        .expect("path")
        .to_owned();
    let manifest = s.service.layout().resolve(&format!("{rel}/extension.json"));
    let mut bytes = std::fs::read(&manifest).expect("manifest");
    bytes.push(b'\n');
    std::fs::write(&manifest, bytes).expect("tamper");

    let listed = s
        .service
        .list()
        .expect("one tampered package never fails the list");
    let ids: Vec<_> = listed.iter().map(|item| item.id.as_str()).collect();
    assert_eq!(ids, ["acme.kit", "other.kit"]);
    let problem = listed[0]
        .problem
        .as_ref()
        .expect("the tampered package has a problem");
    assert_eq!(problem.code, codes::TAMPERED);
    assert_eq!(listed[0].state, ItemState::Enabled);
    assert!(listed[0].installed.is_some());
    assert!(listed[0].agents.is_empty() && listed[0].permissions.is_empty());
    assert!(listed[1].problem.is_none());

    let item = s
        .service
        .get("acme.kit")
        .expect("a tampered package is still an item");
    assert_eq!(
        item.problem.map(|problem| problem.code).as_deref(),
        Some(codes::TAMPERED)
    );
    assert!(s.service.get("other.kit").expect("item").problem.is_none());
    let error = s
        .service
        .asset("acme.kit", "media/logo.svg")
        .expect_err("files that cannot be trusted are never served");
    assert_eq!(error.code(), codes::TAMPERED);
}

#[test]
fn an_item_lists_only_the_links_its_package_names() {
    let s = setup(FakeHost::new().with_program("kit"));
    let mut manifest = agent_package("acme", "kit", "kit");
    manifest["listing"]["website"] = json!("https://acme.example");
    manifest["listing"]["terms"] = json!("https://acme.example/terms");
    let source = s.package_dir("kit", &manifest);
    s.install(&source, false).expect("installs");
    let value = serde_json::to_value(s.service.get("acme.kit").expect("item")).expect("serializes");
    assert_eq!(value["listing"]["website"], "https://acme.example");
    assert_eq!(value["listing"]["terms"], "https://acme.example/terms");
    assert!(
        value["listing"].get("privacy").is_none(),
        "a link the package does not name is not sent"
    );
}

#[test]
fn setting_items_expose_enum_choices_secret_ref_and_field_metadata() {
    let s = setup(FakeHost::new().with_program("kit"));
    let mut manifest = agent_package("acme", "kit", "kit");
    manifest["contributes"]["settings"] = json!([
        {
            "key": "mode",
            "title": "Mode",
            "type": "enum",
            "choices": ["fast", "thorough"],
            "default": "fast",
            "help": "Pick execution speed"
        },
        {
            "key": "api_key",
            "title": "API key",
            "type": "secret_ref",
            "default": null,
            "placeholder": "VAULT_SECRET_NAME"
        }
    ]);
    let source = s.package_dir("kit", &manifest);
    s.install(&source, false).expect("installs");
    let value = serde_json::to_value(s.service.get("acme.kit").expect("item")).expect("serializes");
    assert_eq!(value["settings"][0]["type"], "enum");
    assert_eq!(value["settings"][0]["choices"], json!(["fast", "thorough"]));
    assert_eq!(value["settings"][0]["help"], "Pick execution speed");
    assert_eq!(value["settings"][1]["type"], "secret_ref");
    assert_eq!(value["settings"][1]["placeholder"], "VAULT_SECRET_NAME");
}
