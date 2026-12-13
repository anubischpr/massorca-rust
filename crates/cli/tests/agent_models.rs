//! `massorca agent models <KIND>`: the models a kind's picker offers for an account, the declared choices first and then what
//! the kind's vendor CLI lists (decision 0166). The fake agent answers each listing from the token of the account home, so
//! every account has its own list and no vendor CLI runs.

mod harness;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use harness::{ChildGuard, Sandbox, massorca_in, stdout_text};
use serde_json::{Value, json};

/// A fake token whose account lists two models. Each account has its own identity, so an import is never taken for the
/// same login as another account's (decision 0098).
const ALPHA_TOKEN: &str = r#"{"fake":true,"email":"alpha@example.com","refresh":"fake-secret-value","listing":["alpha:Alpha","beta:Beta"]}"#;
/// A fake token of a second account, which lists another model.
const GAMMA_TOKEN: &str = r#"{"fake":true,"email":"gamma@example.com","refresh":"fake-secret-value","listing":["gamma:Gamma"]}"#;
/// A fake token whose account lists the declared model with the model id the vendor says it runs now.
const RESOLVED_TOKEN: &str = r#"{"fake":true,"email":"resolved@example.com","refresh":"fake-secret-value","listing":["declared:Opus:claude-opus-5-5","other:Other"]}"#;
/// A fake token whose account lists the declared model with no resolved model id.
const UNRESOLVED_TOKEN: &str = r#"{"fake":true,"email":"unresolved@example.com","refresh":"fake-secret-value","listing":["declared:Opus"]}"#;
/// A fake token with no listing, so its account's listing names no model.
const BARE_TOKEN: &str = r#"{"fake":true,"refresh":"fake-secret-value"}"#;
/// The stream-json control request a Claude-style listing writes to its stdin (decision 0166).
const CLAUDE_REQUEST: &str = "{\"type\":\"control_request\",\"request_id\":\"massorca-model-discovery\",\"request\":{\"subtype\":\"list_models\"}}\n";

fn path_text(path: &Path) -> &str {
    path.to_str().expect("a UTF-8 path")
}

/// The kind a declaration names: its fake program, its account home, and one declared model, `declared`.
fn kind_json(id: &str, discover: Value) -> String {
    json!({
        "id": id,
        "name": id,
        "icon": "bot",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "status": { "mechanism": "none" },
        "credentials": { "home_env": "FAKE_AGENT_HOME", "files": ["token.json"] },
        "accounts": {
            "login": ["login"],
            "logout": ["logout"],
            "check": {
                "args": ["whoami"],
                "signed_in_exit": 0,
                "identity_pattern": "signed in as (\\S+)"
            }
        },
        "model": {
            "flag": "--model",
            "choices": [{ "id": "declared", "label": "Declared", "default": true }],
            "discover": discover
        }
    })
    .to_string()
}

/// Declares `listed`, whose listing is one line per model, and `claude-like`, whose listing is a stream-json control
/// request answered on stdin.
fn declare_kinds(sandbox: &Sandbox) {
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    sandbox.prepare_profile("default");
    fs::create_dir_all(&dir).expect("create the kinds directory");
    let lines = json!({ "args": ["models"], "format": "lines" });
    fs::write(dir.join("listed.json"), kind_json("listed", lines)).expect("write the listed kind");
    let stream = json!({
        "args": ["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose"],
        "stdin": CLAUDE_REQUEST,
        "format": "claude-control"
    });
    fs::write(
        dir.join("claude-like.json"),
        kind_json("claude-like", stream),
    )
    .expect("write the claude-like kind");
}

/// Starts the service with `env` set on it, and waits until it runs.
fn start_service(sandbox: &Sandbox, env: &[(&str, &str)]) -> ChildGuard {
    sandbox.track("default");
    let mut command = massorca_in(sandbox.home());
    command
        .args(["--profile", "default", "service", "run"])
        .env_remove("FAKE_AGENT_HOME")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (name, value) in env {
        command.env(name, value);
    }
    let guard = ChildGuard::new(command.spawn().expect("the service starts"));
    sandbox.wait_for_running("default", true);
    guard
}

/// Imports a source holding `token` as a new account of `kind`, labelled `label`.
fn import(sandbox: &Sandbox, kind: &str, label: &str, token: &str) {
    let source = sandbox.home().join(format!("source-{kind}-{label}"));
    fs::create_dir_all(&source).expect("the import source");
    fs::write(source.join("token.json"), token).expect("the fake token");
    sandbox.json_ok(
        "default",
        &[
            "agent",
            "accounts",
            "import",
            kind,
            "--from",
            path_text(&source),
            "--label",
            label,
        ],
    );
}

/// The id of the account of `kind` labelled `label`.
fn account_id(sandbox: &Sandbox, kind: &str, label: &str) -> String {
    let listed = sandbox.json_ok("default", &["agent", "accounts", "list", kind]);
    listed["accounts"]
        .as_array()
        .expect("an accounts array")
        .iter()
        .find(|account| account["label"] == label)
        .unwrap_or_else(|| panic!("no account labelled {label}"))["id"]
        .as_str()
        .expect("an account id")
        .to_owned()
}

/// The models of an `agent models` document, by id, in order.
fn ids(models: &Value) -> Vec<&str> {
    models["models"]
        .as_array()
        .expect("a models array")
        .iter()
        .map(|model| model["id"].as_str().expect("a model id"))
        .collect()
}

/// `agent models <kind> --account <id>` as a document, with `extra` arguments appended.
fn models_of(sandbox: &Sandbox, kind: &str, account: &str, extra: &[&str]) -> Value {
    let mut args = vec!["agent", "models", kind, "--account", account];
    args.extend_from_slice(extra);
    sandbox.json_ok("default", &args)
}

/// How many times the fake agent's listing ran, as the counter file records it.
fn calls(counter: &Path) -> usize {
    fs::read_to_string(counter).map_or(0, |text| text.lines().count())
}

/// The codex kind the listing test declares: the declaration's model families and effort levels, the fake agent as its
/// program, and the app-server listing format (decision 0166, amendment). It takes its own id, since the built-in `codex`
/// package owns that id and a profile kind may not reuse it.
fn codex_kind_json() -> String {
    json!({
        "id": "codex-listing",
        "name": "Codex listing",
        "icon": "bot",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "status": { "mechanism": "none" },
        "credentials": { "home_env": "FAKE_AGENT_HOME", "files": ["token.json"] },
        "accounts": {
            "login": ["login"],
            "logout": ["logout"],
            "check": {
                "args": ["whoami"],
                "signed_in_exit": 0,
                "identity_pattern": "signed in as (\\S+)"
            }
        },
        "model": {
            "args": ["-m", "{value}"],
            "choices": [
                { "id": "gpt-6.2-astra", "label": "GPT-6.2 Astra", "efforts": ["low", "medium", "high", "xhigh", "max", "ultra"] },
                { "id": "gpt-6.2-sol", "label": "GPT-6.2 Sol", "efforts": ["low", "medium", "high", "xhigh", "max", "ultra"] },
                { "id": "gpt-6.1-terra", "label": "GPT-6.1 Terra", "efforts": ["low", "medium", "high", "xhigh", "max", "ultra"] },
                { "id": "gpt-6-luna", "label": "GPT-6 Luna", "efforts": ["low", "medium", "high", "xhigh", "max"] }
            ],
            "discover": { "args": ["app-server"], "format": "codex-app-server" }
        },
        "effort": {
            "args": ["-c", "model_reasoning_effort={value}"],
            "levels": [
                { "id": "minimal", "label": "Minimal" },
                { "id": "low", "label": "Low" },
                { "id": "medium", "label": "Medium" },
                { "id": "high", "label": "High" },
                { "id": "xhigh", "label": "Extra high" },
                { "id": "max", "label": "Max" },
                { "id": "ultra", "label": "Ultra" }
            ],
            "default": "medium"
        }
    })
    .to_string()
}

/// Declares the codex kind in the sandbox's profile.
fn declare_codex(sandbox: &Sandbox) {
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    sandbox.prepare_profile("default");
    fs::create_dir_all(&dir).expect("create the kinds directory");
    fs::write(dir.join("codex-listing.json"), codex_kind_json()).expect("write the codex kind");
}

/// The captured `--list-models` output of a Gentle Shell CLI: its preamble, then the model table (decision 0166, amendment).
fn pi_table_fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/pi-model-table.txt")
}

/// The ids the captured table lists, in its order.
const PI_IDS: [&str; 12] = [
    "nan/deepseek-v4-flash",
    "nan/deepseek-v4-pro",
    "nan/gemma4",
    "nan/glm5.3",
    "nan/glm5.3-flash",
    "nan/hy4",
    "nan/kimi-k3.1-pro",
    "nan/mimo-v2.6-flash",
    "nan/qwen3.6",
    "nan/qwen3.8-flash",
    "nan/qwen3.8-max",
    "nan/plain-chat",
];

/// The file the fake agent appends a line to for each `--list-models` run.
fn pi_runs(sandbox: &Sandbox) -> PathBuf {
    sandbox.home().join("pi-runs.txt")
}

/// A preamble with no model table, as a run prints when its setup failed before the table.
fn pi_preamble_only(sandbox: &Sandbox) -> PathBuf {
    let path = sandbox.home().join("pi-preamble-only.txt");
    fs::write(
        &path,
        "gentle-shell: automatic setup failed (exit 1); starting anyway\nError: the companion package index could not be read\n",
    )
    .expect("the preamble");
    path
}

/// A copy of the fake agent, the program a `pi-table` kind runs. Its file can be touched without changing the binary the
/// other tests run.
fn fake_agent_copy(sandbox: &Sandbox, name: &str) -> PathBuf {
    let copy = sandbox
        .home()
        .join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    fs::copy(env!("CARGO_BIN_EXE_massorca-fake-agent"), &copy).expect("copy the fake agent");
    copy
}

/// A profile kind whose listing is the `pi-table` format, as the built-in gentle-shell declaration is, run as `program`. Its
/// account home is the fake agent's, so the fake's sign-in check finds the imported token.
fn pi_kind_json(id: &str, program: &Path) -> String {
    json!({
        "id": id,
        "name": id,
        "icon": "bot",
        "program": [path_text(program)],
        "prompt": { "mode": "argv" },
        "status": { "mechanism": "none" },
        "credentials": { "home_env": "FAKE_AGENT_HOME", "files": ["token.json"] },
        "accounts": {
            "login": ["login"],
            "logout": ["logout"],
            "check": {
                "args": ["whoami"],
                "signed_in_exit": 0,
                "identity_pattern": "signed in as (\\S+)"
            }
        },
        "model": {
            "flag": "--model",
            "discover": { "args": ["--list-models"], "format": "pi-table" }
        },
        "effort": {
            "flag": "--thinking",
            "levels": [
                { "id": "off", "label": "Off" },
                { "id": "low", "label": "Low" },
                { "id": "high", "label": "High" }
            ]
        }
    })
    .to_string()
}

/// Declares the `pi-table` kind `id` in the sandbox's profile, running `program`.
fn declare_pi_kind(sandbox: &Sandbox, id: &str, program: &Path) {
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    sandbox.prepare_profile("default");
    fs::create_dir_all(&dir).expect("create the kinds directory");
    fs::write(dir.join(format!("{id}.json")), pi_kind_json(id, program))
        .expect("write the pi kind");
}

/// Starts the service for a `pi-table` test: the fake agent counts its runs in [`pi_runs`] and prints `output`, with `extra`
/// set as well.
fn pi_service(sandbox: &Sandbox, output: &Path, extra: &[(&str, &str)]) -> ChildGuard {
    let runs = pi_runs(sandbox);
    let mut env = vec![
        ("FAKE_AGENT_PI_RUNS", path_text(&runs)),
        ("FAKE_AGENT_PI_OUTPUT", path_text(output)),
    ];
    env.extend_from_slice(extra);
    start_service(sandbox, &env)
}

/// The model of `models` whose id is `id`.
fn model_named<'a>(models: &'a Value, id: &str) -> &'a Value {
    models["models"]
        .as_array()
        .expect("a models array")
        .iter()
        .find(|model| model["id"] == id)
        .unwrap_or_else(|| panic!("no model {id} in {models}"))
}

/// The `model/list` reply the fake app-server answers with: a fixture written from the documented shape.
fn codex_models_fixture() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/codex-model-list.json")
}

/// The ids of the recorded codex-cli 0.172.0 listing, in the order `agent models` shows them: the newest stable model of each
/// declared family first, then the rest in the listing's order (decision 0166, amendment).
const CAPTURED_ORDER: [&str; 10] = [
    "gpt-6.2-astra",
    "gpt-6.2-sol",
    "gpt-6.1-terra",
    "gpt-6-luna",
    "gpt-6.1-sol",
    "gpt-6-astra",
    "gpt-6-sol",
    "gpt-5.6-sol",
    "gpt-5.6-terra",
    "gpt-5.6-luna",
];

#[test]
fn agent_models_codex_lists_the_recorded_models_with_the_newest_of_each_family_first() {
    let sandbox = Sandbox::new();
    declare_codex(&sandbox);
    let fixture = codex_models_fixture();
    let _service = start_service(&sandbox, &[("FAKE_CODEX_MODELS", path_text(&fixture))]);
    import(&sandbox, "codex-listing", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "codex-listing", "alpha");

    let models = models_of(&sandbox, "codex-listing", &alpha, &[]);
    assert_eq!(ids(&models), CAPTURED_ORDER, "{models}");
    let featured: Vec<&str> = ids(&models).into_iter().take(4).collect();
    assert_eq!(
        featured,
        [
            "gpt-6.2-astra",
            "gpt-6.2-sol",
            "gpt-6.1-terra",
            "gpt-6-luna"
        ],
        "the featured four lead; the other six are under More models: {models}"
    );
    assert_eq!(
        models["models"][1]["label"], "GPT-6.2 Sol",
        "a label is written in one form: {models}"
    );
    assert_eq!(
        models["models"][4]["label"], "GPT-6.1 Sol",
        "a discovered label is written in one form: {models}"
    );
    assert_eq!(
        models["models"][0]["efforts"],
        json!(["low", "medium", "high", "xhigh", "max", "ultra"]),
        "the levels the listing names are offered for the declared model: {models}"
    );
    assert_eq!(
        models["models"][3]["efforts"],
        json!(["low", "medium", "high", "xhigh", "max"]),
        "luna takes low to max: {models}"
    );
    assert_eq!(models["models"][0]["source"], "declared", "{models}");
    assert_eq!(models["models"][4]["source"], "discovered", "{models}");
    assert!(
        models["models"]
            .as_array()
            .expect("a models array")
            .iter()
            .all(|model| model.get("default").is_none()),
        "a listing's isDefault does not make a default: {models}"
    );
}

#[test]
fn agent_models_codex_follows_the_cursor_of_each_page() {
    let sandbox = Sandbox::new();
    declare_codex(&sandbox);
    let fixture = codex_models_fixture();
    let requests = sandbox.home().join("app-server-requests.log");
    let _service = start_service(
        &sandbox,
        &[
            ("FAKE_CODEX_MODELS", path_text(&fixture)),
            ("FAKE_CODEX_PAGE_SIZE", "4"),
            ("FAKE_CODEX_STDIN_LOG", path_text(&requests)),
        ],
    );
    import(&sandbox, "codex-listing", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "codex-listing", "alpha");

    let models = models_of(&sandbox, "codex-listing", &alpha, &[]);
    assert_eq!(
        ids(&models),
        CAPTURED_ORDER,
        "three pages of 4, 4 and 2 make the same list: {models}"
    );
    let sent = fs::read_to_string(&requests).expect("the requests are logged");
    let cursors: Vec<Value> = sent
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|message| message["method"] == "model/list")
        .map(|page| page["params"].get("cursor").cloned().unwrap_or(Value::Null))
        .collect();
    assert_eq!(
        cursors,
        [Value::Null, json!("4"), json!("8")],
        "each page asks for the cursor the page before it named: {sent}"
    );
}

#[test]
fn agent_models_codex_lists_while_the_app_server_writes_a_log_line_to_stderr() {
    let sandbox = Sandbox::new();
    declare_codex(&sandbox);
    let fixture = codex_models_fixture();
    let _service = start_service(
        &sandbox,
        &[
            ("FAKE_CODEX_MODELS", path_text(&fixture)),
            (
                "FAKE_CODEX_STDERR",
                "unrecognized configuration setting: features.plugins",
            ),
        ],
    );
    import(&sandbox, "codex-listing", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "codex-listing", "alpha");

    let models = models_of(&sandbox, "codex-listing", &alpha, &[]);
    assert_eq!(
        ids(&models),
        CAPTURED_ORDER,
        "a log line on stderr is not a failure: {models}"
    );
    assert!(models.get("error").is_none(), "{models}");
}

#[test]
fn the_declared_models_come_first_and_the_listed_ones_follow_for_the_account() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let _service = start_service(&sandbox, &[]);
    import(&sandbox, "listed", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "listed", "alpha");

    let models = models_of(&sandbox, "listed", &alpha, &[]);
    assert_eq!(ids(&models), ["declared", "alpha", "beta"], "{models}");
    assert_eq!(models["models"][0]["source"], "declared");
    assert_eq!(models["models"][0]["default"], true);
    assert_eq!(models["models"][1]["source"], "discovered");
    assert!(models["fetched_at_ms"].as_u64().is_some(), "{models}");
    assert!(models.get("error").is_none(), "{models}");
    assert!(models.get("featured").is_none(), "{models}");
}

#[test]
fn a_listing_is_answered_from_the_cache_until_refresh_asks_again() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let counter = sandbox.home().join("listing-calls.txt");
    let _service = start_service(
        &sandbox,
        &[("FAKE_AGENT_MODELS_COUNT", path_text(&counter))],
    );
    import(&sandbox, "listed", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "listed", "alpha");

    models_of(&sandbox, "listed", &alpha, &[]);
    models_of(&sandbox, "listed", &alpha, &[]);
    assert_eq!(
        calls(&counter),
        1,
        "the second call is served from the cache"
    );

    models_of(&sandbox, "listed", &alpha, &["--refresh"]);
    assert_eq!(calls(&counter), 2, "--refresh asks the vendor CLI again");
}

#[test]
fn each_account_lists_its_own_models() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let _service = start_service(&sandbox, &[]);
    import(&sandbox, "listed", "alpha", ALPHA_TOKEN);
    import(&sandbox, "listed", "gamma", GAMMA_TOKEN);
    let alpha = account_id(&sandbox, "listed", "alpha");
    let gamma = account_id(&sandbox, "listed", "gamma");

    assert_eq!(
        ids(&models_of(&sandbox, "listed", &alpha, &[])),
        ["declared", "alpha", "beta"]
    );
    assert_eq!(
        ids(&models_of(&sandbox, "listed", &gamma, &[])),
        ["declared", "gamma"],
        "one account's list never answers for another"
    );
}

#[test]
fn a_stream_json_listing_gets_its_request_on_stdin_and_lists_its_rows() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let _service = start_service(&sandbox, &[]);
    import(&sandbox, "claude-like", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "claude-like", "alpha");

    let models = models_of(&sandbox, "claude-like", &alpha, &[]);
    assert_eq!(ids(&models), ["declared", "alpha", "beta"], "{models}");
    assert_eq!(
        models["models"][1]["efforts"],
        json!([]),
        "a row that takes no effort"
    );
}

/// The label `agent kinds` gives `kind`'s model choice `id`.
fn kinds_label(sandbox: &Sandbox, kind: &str, id: &str) -> String {
    let kinds = sandbox.json_ok("default", &["agent", "kinds"]);
    let kind = kinds["kinds"]
        .as_array()
        .expect("a kinds array")
        .iter()
        .find(|entry| entry["id"] == kind)
        .unwrap_or_else(|| panic!("no kind {kind}: {kinds}"));
    kind["model"]["choices"]
        .as_array()
        .expect("a choices array")
        .iter()
        .find(|choice| choice["id"] == id)
        .unwrap_or_else(|| panic!("no choice {id}: {kind}"))["label"]
        .as_str()
        .expect("a label")
        .to_owned()
}

#[test]
fn a_model_the_vendor_resolves_reads_as_its_version_in_the_models_and_the_kinds() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let _service = start_service(&sandbox, &[]);
    import(&sandbox, "claude-like", "resolved", RESOLVED_TOKEN);
    let resolved = account_id(&sandbox, "claude-like", "resolved");
    assert_eq!(
        kinds_label(&sandbox, "claude-like", "declared"),
        "Declared",
        "nothing is listed yet, so the declared label stands"
    );

    let models = models_of(&sandbox, "claude-like", &resolved, &[]);
    assert_eq!(models["models"][0]["label"], "Opus 5.5", "{models}");
    assert_eq!(models["models"][1]["label"], "Other", "{models}");
    assert_eq!(
        kinds_label(&sandbox, "claude-like", "declared"),
        "Opus 5.5",
        "agent kinds reads the catalog's last listing for the active account"
    );
}

/// Waits until `check` holds, asking again every 200 ms for at most 30 seconds.
fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !check() {
        assert!(Instant::now() < deadline, "{what} did not happen in time");
        thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn agent_kinds_lists_the_active_account_in_the_background_and_reads_as_its_version_later() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let counter = sandbox.home().join("background-calls.txt");
    let _service = start_service(
        &sandbox,
        &[("FAKE_AGENT_MODELS_COUNT", path_text(&counter))],
    );
    import(&sandbox, "claude-like", "resolved", RESOLVED_TOKEN);

    assert_eq!(
        kinds_label(&sandbox, "claude-like", "declared"),
        "Declared",
        "the first answer does not wait for the listing it starts"
    );
    eventually("the versioned label", || {
        kinds_label(&sandbox, "claude-like", "declared") == "Opus 5.5"
    });
    assert_eq!(
        calls(&counter),
        1,
        "one background listing, and none once its answer is fresh"
    );
}

#[test]
fn two_agent_kinds_calls_in_a_row_start_one_background_listing() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let counter = sandbox.home().join("dedupe-calls.txt");
    // The listing hangs under a one-minute limit, so it is still running when the second call comes, and a call that
    // waited for it would take that minute.
    let _service = start_service(
        &sandbox,
        &[
            ("FAKE_AGENT_MODELS_COUNT", path_text(&counter)),
            ("FAKE_AGENT_MODELS_HANG", "1"),
            ("MASSORCA_MODEL_LISTING_TIMEOUT_MS", "60000"),
        ],
    );
    import(&sandbox, "claude-like", "resolved", RESOLVED_TOKEN);

    let started = Instant::now();
    kinds_label(&sandbox, "claude-like", "declared");
    kinds_label(&sandbox, "claude-like", "declared");
    assert!(
        started.elapsed() < Duration::from_secs(45),
        "agent kinds never waits for a hung listing"
    );
    eventually("the background listing", || calls(&counter) >= 1);
    thread::sleep(Duration::from_secs(1));
    assert_eq!(
        calls(&counter),
        1,
        "the second call joins the listing in flight"
    );
}

#[test]
fn a_model_the_vendor_does_not_resolve_keeps_its_declared_label() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let _service = start_service(&sandbox, &[]);
    import(&sandbox, "claude-like", "unresolved", UNRESOLVED_TOKEN);
    let unresolved = account_id(&sandbox, "claude-like", "unresolved");

    let models = models_of(&sandbox, "claude-like", &unresolved, &[]);
    assert_eq!(models["models"][0]["label"], "Declared", "{models}");
    assert_eq!(kinds_label(&sandbox, "claude-like", "declared"), "Declared");
}

#[test]
fn a_listing_that_names_no_model_reports_it_and_keeps_the_declared_models() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let _service = start_service(&sandbox, &[]);
    import(&sandbox, "listed", "bare", BARE_TOKEN);
    let bare = account_id(&sandbox, "listed", "bare");

    let models = models_of(&sandbox, "listed", &bare, &[]);
    assert_eq!(ids(&models), ["declared"], "{models}");
    assert_eq!(models["error"]["code"], "no_models", "{models}");
    assert!(models.get("fetched_at_ms").is_none(), "{models}");
}

#[test]
fn a_vendor_cli_that_fails_reports_failed_and_keeps_the_declared_models() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let _service = start_service(&sandbox, &[("FAKE_AGENT_MODELS_FAIL", "1")]);
    import(&sandbox, "listed", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "listed", "alpha");

    let models = models_of(&sandbox, "listed", &alpha, &[]);
    assert_eq!(ids(&models), ["declared"], "{models}");
    assert_eq!(models["error"]["code"], "failed", "{models}");
}

#[test]
fn a_vendor_cli_that_hangs_is_stopped_at_the_time_limit() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let _service = start_service(
        &sandbox,
        &[
            ("FAKE_AGENT_MODELS_HANG", "1"),
            ("MASSORCA_MODEL_LISTING_TIMEOUT_MS", "500"),
        ],
    );
    import(&sandbox, "listed", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "listed", "alpha");

    let started = Instant::now();
    let models = models_of(&sandbox, "listed", &alpha, &[]);
    assert_eq!(models["error"]["code"], "timed_out", "{models}");
    assert_eq!(ids(&models), ["declared"], "{models}");
    assert!(
        started.elapsed().as_secs() < 60,
        "the hung CLI is stopped at the limit, not waited for"
    );
}

#[test]
fn the_text_output_lists_each_model_with_its_default_and_its_source() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let _service = start_service(&sandbox, &[]);
    import(&sandbox, "listed", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "listed", "alpha");

    let outcome = sandbox.run(
        "default",
        &["agent", "models", "listed", "--account", alpha.as_str()],
    );
    let text = stdout_text(&outcome);
    assert!(
        text.contains("declared  Declared  default  declared"),
        "{text}"
    );
    assert!(text.contains("alpha  Alpha  listed"), "{text}");
    assert!(text.contains("beta  Beta  listed"), "{text}");
}

/// The same login as `ALPHA_TOKEN` (the same identity), now listing another model. Importing it updates the account
/// rather than adding one (decision 0098).
const ALPHA_UPDATED_TOKEN: &str = r#"{"fake":true,"email":"alpha@example.com","refresh":"fake-secret-value","listing":["delta:Delta"]}"#;

/// `agent models <KIND>` without an account: the kind's active account, as a document.
fn default_models(sandbox: &Sandbox, kind: &str) -> Value {
    sandbox.json_ok("default", &["agent", "models", kind])
}

#[test]
fn an_import_that_updates_an_account_drops_its_listing() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let counter = sandbox.home().join("update-calls.txt");
    let _service = start_service(
        &sandbox,
        &[("FAKE_AGENT_MODELS_COUNT", path_text(&counter))],
    );
    import(&sandbox, "listed", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "listed", "alpha");
    assert_eq!(
        ids(&models_of(&sandbox, "listed", &alpha, &[])),
        ["declared", "alpha", "beta"]
    );
    assert_eq!(calls(&counter), 1);

    import(&sandbox, "listed", "alpha", ALPHA_UPDATED_TOKEN);
    assert_eq!(
        account_id(&sandbox, "listed", "alpha"),
        alpha,
        "the updated account keeps its id"
    );
    assert_eq!(
        ids(&models_of(&sandbox, "listed", &alpha, &[])),
        ["declared", "delta"]
    );
    assert_eq!(calls(&counter), 2, "the updated login is listed again");
}

#[test]
fn a_change_of_the_active_account_drops_the_default_listing() {
    let sandbox = Sandbox::new();
    declare_kinds(&sandbox);
    let counter = sandbox.home().join("default-calls.txt");
    let _service = start_service(
        &sandbox,
        &[("FAKE_AGENT_MODELS_COUNT", path_text(&counter))],
    );
    import(&sandbox, "listed", "alpha", ALPHA_TOKEN);
    import(&sandbox, "listed", "gamma", GAMMA_TOKEN);
    let alpha = account_id(&sandbox, "listed", "alpha");
    let gamma = account_id(&sandbox, "listed", "gamma");

    // The first imported account is the active one, so a request without an account lists it.
    assert_eq!(
        ids(&default_models(&sandbox, "listed")),
        ["declared", "alpha", "beta"]
    );
    assert_eq!(calls(&counter), 1);

    // Activating gamma and then alpha again changes the active account twice; the default listing runs again.
    sandbox.json_ok(
        "default",
        &["agent", "accounts", "activate", "listed", gamma.as_str()],
    );
    sandbox.json_ok(
        "default",
        &["agent", "accounts", "activate", "listed", alpha.as_str()],
    );
    assert_eq!(
        ids(&default_models(&sandbox, "listed")),
        ["declared", "alpha", "beta"]
    );
    assert_eq!(
        calls(&counter),
        2,
        "the active account changed, so the default listing ran again"
    );
}

#[test]
fn agent_models_pi_table_lists_each_model_of_its_table_with_the_efforts_it_takes() {
    let sandbox = Sandbox::new();
    let program = fake_agent_copy(&sandbox, "pi-agent");
    declare_pi_kind(&sandbox, "pi-listing", &program);
    let _service = pi_service(&sandbox, &pi_table_fixture(), &[]);
    import(&sandbox, "pi-listing", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "pi-listing", "alpha");

    let models = models_of(&sandbox, "pi-listing", &alpha, &[]);
    assert_eq!(ids(&models), PI_IDS, "{models}");
    let glm = model_named(&models, "nan/glm5.3");
    assert_eq!(glm["source"], "discovered", "{models}");
    assert!(
        glm.get("efforts").is_none(),
        "thinking yes takes every level of the kind, which an absent list says: {glm}"
    );
    assert_eq!(
        model_named(&models, "nan/plain-chat")["efforts"],
        json!([]),
        "thinking no takes no level: {models}"
    );
    assert_eq!(
        calls(&pi_runs(&sandbox)),
        1,
        "one read runs the program once"
    );
}

#[test]
fn agent_models_pi_table_runs_once_per_program_version_however_often_it_is_read() {
    let sandbox = Sandbox::new();
    let program = fake_agent_copy(&sandbox, "pi-agent");
    declare_pi_kind(&sandbox, "pi-listing", &program);
    let _service = pi_service(&sandbox, &pi_table_fixture(), &[]);
    import(&sandbox, "pi-listing", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "pi-listing", "alpha");
    let runs = pi_runs(&sandbox);

    assert_eq!(ids(&models_of(&sandbox, "pi-listing", &alpha, &[])), PI_IDS);
    assert_eq!(ids(&models_of(&sandbox, "pi-listing", &alpha, &[])), PI_IDS);
    assert_eq!(
        calls(&runs),
        1,
        "two reads of one program version run it once"
    );

    models_of(&sandbox, "pi-listing", &alpha, &["--refresh"]);
    assert_eq!(
        calls(&runs),
        1,
        "--refresh does not run a pi-table program again for its version"
    );

    let touched = fs::File::options()
        .write(true)
        .open(&program)
        .expect("the program copy");
    touched
        .set_modified(SystemTime::now() + Duration::from_secs(3600))
        .expect("a new modified time");
    drop(touched);
    assert_eq!(ids(&models_of(&sandbox, "pi-listing", &alpha, &[])), PI_IDS);
    assert_eq!(
        calls(&runs),
        2,
        "a new modified time is a new program version, so it runs once more"
    );
}

#[test]
fn agent_models_pi_table_without_a_table_is_a_failure_not_an_empty_listing() {
    let sandbox = Sandbox::new();
    let program = fake_agent_copy(&sandbox, "pi-agent");
    declare_pi_kind(&sandbox, "pi-listing", &program);
    let _service = pi_service(&sandbox, &pi_preamble_only(&sandbox), &[]);
    import(&sandbox, "pi-listing", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "pi-listing", "alpha");

    let models = models_of(&sandbox, "pi-listing", &alpha, &[]);
    assert!(ids(&models).is_empty(), "{models}");
    assert_eq!(
        models["error"]["code"], "failed",
        "output with no table is a failed listing, not no models: {models}"
    );
    assert!(models.get("fetched_at_ms").is_none(), "{models}");

    let again = models_of(&sandbox, "pi-listing", &alpha, &[]);
    assert_eq!(again["error"]["code"], "failed", "{again}");
    assert_eq!(
        calls(&pi_runs(&sandbox)),
        1,
        "a failed run is not run again for its program version"
    );
}

#[test]
fn agent_models_pi_table_lists_its_table_when_the_setup_exits_non_zero() {
    let sandbox = Sandbox::new();
    let program = fake_agent_copy(&sandbox, "pi-agent");
    declare_pi_kind(&sandbox, "pi-listing", &program);
    let _service = pi_service(
        &sandbox,
        &pi_table_fixture(),
        &[("FAKE_AGENT_PI_EXIT_FAIL", "1")],
    );
    import(&sandbox, "pi-listing", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "pi-listing", "alpha");

    let models = models_of(&sandbox, "pi-listing", &alpha, &[]);
    assert_eq!(
        ids(&models),
        PI_IDS,
        "a table printed by a setup that then exited non-zero is the listing: {models}"
    );
    assert!(models.get("error").is_none(), "{models}");
}

#[test]
fn pi_table_listing_is_never_run_in_the_background() {
    let sandbox = Sandbox::new();
    let program = fake_agent_copy(&sandbox, "pi-agent");
    declare_pi_kind(&sandbox, "pi-listing", &program);
    let _service = pi_service(&sandbox, &pi_table_fixture(), &[]);
    import(&sandbox, "pi-listing", "alpha", ALPHA_TOKEN);

    sandbox.json_ok("default", &["agent", "kinds"]);
    sandbox.json_ok("default", &["agent", "kinds"]);
    thread::sleep(Duration::from_secs(1));
    assert_eq!(
        calls(&pi_runs(&sandbox)),
        0,
        "a pi-table listing runs only when an agent models call asks for it"
    );
}

/// A token whose account lists a captured agy listing's rows: grouped variants, orchestrators and a Claude model.
const GROUPED_TOKEN: &str = r#"{"fake":true,"email":"grouped@example.com","refresh":"fake-secret-value","listing":["gemini-4-neon-high:Gemini 4 Neon (High)","gemini-4-neon-xhigh:Gemini 4 Neon (XHigh)","gemini-4-carbon-medium:Gemini 4 Carbon (Medium)","gemini-4-carbon-high:Gemini 4 Carbon (High)","gemini-pro-orchestrator-neon:Orchestrator (Neon)","gemini-pro-orchestrator:Orchestrator (Carbon)","gemini-pro-orchestrator-argon:Orchestrator (Argon)","claude-opus-5-5-low:Claude Opus 5.5 (Low)","claude-opus-5-5-high:Claude Opus 5.5 (High)"]}"#;

/// The kind whose listing groups each model's levels (`group_levels`), with the levels a grouped model takes and the
/// vendor's own models featured.
fn grouped_kind_json() -> String {
    json!({
        "id": "grouped",
        "name": "grouped",
        "icon": "bot",
        "program": [env!("CARGO_BIN_EXE_massorca-fake-agent")],
        "prompt": { "mode": "argv" },
        "status": { "mechanism": "none" },
        "credentials": { "home_env": "FAKE_AGENT_HOME", "files": ["token.json"] },
        "accounts": {
            "login": ["login"],
            "logout": ["logout"],
            "check": {
                "args": ["whoami"],
                "signed_in_exit": 0,
                "identity_pattern": "signed in as (\\S+)"
            }
        },
        "model": {
            "flag": "--model",
            "choices": [],
            "discover": {
                "args": ["models"],
                "format": "lines",
                "group_levels": true,
                "group_variants": true,
                "featured_prefix": "gemini-",
                "variant_planners": [
                    { "variant": "gemini-pro-orchestrator-neon", "planner": "gemini-4-neon" },
                    { "variant": "gemini-pro-orchestrator", "planner": "gemini-4-carbon" },
                    { "variant": "gemini-pro-orchestrator-argon", "planner": "claude-opus-5-5" }
                ]
            }
        },
        "effort": {
            "flag": "--effort",
            "levels": [
                { "id": "low", "label": "Low" },
                { "id": "medium", "label": "Medium" },
                { "id": "high", "label": "High" },
                { "id": "xhigh", "label": "Extra high" },
                { "id": "max", "label": "Max" }
            ]
        },
        "launch_settings": {
            "flag": "--settings",
            "json_path": "orchestrator",
            "when_model_prefix": "gemini-pro-orchestrator",
            "fields": [
                { "id": "planner", "label": "Orchestrator model", "help": "Plans the work." },
                { "id": "executor", "label": "Executor model", "help": "Carries out the plan." }
            ]
        }
    })
    .to_string()
}

/// Adds a folder project and the workspace `main` a start runs in, as the other agent suites do.
fn main_workspace(sandbox: &Sandbox) {
    let folder = sandbox.home().join("notes");
    fs::create_dir_all(&folder).expect("create folder");
    let folder_text = path_text(&folder).to_owned();
    sandbox.json_ok(
        "default",
        &["project", "add", folder_text.as_str(), "--folder"],
    );
    sandbox.json_ok("default", &["workspace", "create", "notes", "main"]);
}

/// The lines on the screen of `terminal`.
fn screen_lines(sandbox: &Sandbox, terminal: &str) -> Vec<String> {
    let screen = sandbox.json_ok("default", &["terminal", "screen", terminal]);
    screen["lines"]
        .as_array()
        .map(|lines| {
            lines
                .iter()
                .filter_map(|line| line.as_str().map(|line| line.trim().to_owned()))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn a_grouped_listing_shows_one_row_per_model_with_its_levels_and_the_vendors_models_first() {
    let sandbox = Sandbox::new();
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    sandbox.prepare_profile("default");
    fs::create_dir_all(&dir).expect("create the kinds directory");
    fs::write(dir.join("grouped.json"), grouped_kind_json()).expect("write the grouped kind");
    let _service = start_service(&sandbox, &[]);
    import(&sandbox, "grouped", "alpha", GROUPED_TOKEN);
    let alpha = account_id(&sandbox, "grouped", "alpha");

    let models = models_of(&sandbox, "grouped", &alpha, &[]);
    assert_eq!(
        ids(&models),
        [
            "gemini-4-neon",
            "gemini-4-carbon",
            "gemini-pro-orchestrator-neon",
            "claude-opus-5-5"
        ],
        "{models}"
    );
    assert_eq!(models["models"][0]["label"], "Gemini 4 Neon", "{models}");
    assert_eq!(models["featured"], 3, "{models}");
    assert_eq!(
        models["models"][0]["efforts"],
        json!(["high", "xhigh"]),
        "{models}"
    );
    assert_eq!(models["models"][0]["default_effort"], "high", "{models}");
    assert_eq!(
        models["models"][1]["efforts"],
        json!(["medium", "high"]),
        "{models}"
    );
    assert_eq!(models["models"][2]["label"], "Orchestrator", "{models}");
    assert_eq!(models["models"][2]["efforts"], json!([]), "{models}");
    assert_eq!(
        models["models"][2]["variants"],
        json!([
            { "id": "gemini-pro-orchestrator-neon", "label": "Gemini 4 Neon", "planner": "gemini-4-neon" },
            { "id": "gemini-pro-orchestrator", "label": "Gemini 4 Carbon", "planner": "gemini-4-carbon" },
            { "id": "gemini-pro-orchestrator-argon", "label": "Claude Opus 5.5", "planner": "claude-opus-5-5" }
        ]),
        "{models}"
    );
    assert!(
        !models.to_string().contains("Argon"),
        "the retired name never shows: {models}"
    );
    assert_eq!(
        models["models"][3]["efforts"],
        json!(["low", "high"]),
        "{models}"
    );
}

#[test]
fn a_grouped_model_started_at_a_level_runs_its_variant_id_with_no_effort_flag() {
    let sandbox = Sandbox::new();
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    sandbox.prepare_profile("default");
    fs::create_dir_all(&dir).expect("create the kinds directory");
    fs::write(dir.join("grouped.json"), grouped_kind_json()).expect("write the grouped kind");
    let _service = start_service(&sandbox, &[]);
    import(&sandbox, "grouped", "alpha", GROUPED_TOKEN);
    main_workspace(&sandbox);

    let started = sandbox.json_ok(
        "default",
        &[
            "agent",
            "start",
            "grouped",
            "--workspace",
            "main",
            "--model",
            "gemini-4-neon",
            "--effort",
            "xhigh",
        ],
    );
    let terminal = started["terminal_id"].as_str().expect("terminal id");
    let expected = "fake-agent: model gemini-4-neon-xhigh";
    eventually("the variant id on the agent's screen", || {
        screen_lines(&sandbox, terminal)
            .iter()
            .any(|line| line == expected)
    });
    let lines = screen_lines(&sandbox, terminal);
    assert!(
        !lines
            .iter()
            .any(|line| line.starts_with("fake-agent: effort")),
        "{lines:?}"
    );
}

#[test]
fn agent_models_pi_table_answers_within_the_on_demand_limit_not_the_normal_one() {
    let sandbox = Sandbox::new();
    let program = fake_agent_copy(&sandbox, "pi-agent");
    declare_pi_kind(&sandbox, "pi-listing", &program);
    // The normal limit is half a second, and the program takes two seconds to print its table, as a run that provisions
    // first does: only the longer on-demand limit lets the table through.
    let _service = pi_service(
        &sandbox,
        &pi_table_fixture(),
        &[
            ("FAKE_AGENT_PI_DELAY_MS", "2000"),
            ("MASSORCA_MODEL_LISTING_TIMEOUT_MS", "500"),
            ("MASSORCA_MODEL_ON_DEMAND_TIMEOUT_MS", "20000"),
        ],
    );
    import(&sandbox, "pi-listing", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "pi-listing", "alpha");

    let models = models_of(&sandbox, "pi-listing", &alpha, &[]);
    assert_eq!(ids(&models), PI_IDS, "{models}");
    assert!(models.get("error").is_none(), "{models}");
}

#[test]
fn agent_models_pi_table_is_stopped_at_the_on_demand_limit() {
    let sandbox = Sandbox::new();
    let program = fake_agent_copy(&sandbox, "pi-agent");
    declare_pi_kind(&sandbox, "pi-listing", &program);
    // The normal limit is a minute, so a run stopped well inside it was stopped at the on-demand limit.
    let _service = pi_service(
        &sandbox,
        &pi_table_fixture(),
        &[
            ("FAKE_AGENT_PI_DELAY_MS", "60000"),
            ("MASSORCA_MODEL_LISTING_TIMEOUT_MS", "60000"),
            ("MASSORCA_MODEL_ON_DEMAND_TIMEOUT_MS", "1000"),
        ],
    );
    import(&sandbox, "pi-listing", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "pi-listing", "alpha");

    let started = Instant::now();
    let models = models_of(&sandbox, "pi-listing", &alpha, &[]);
    assert_eq!(models["error"]["code"], "timed_out", "{models}");
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "the hung run stops at its on-demand limit, not the normal one"
    );
}

#[test]
fn a_start_that_names_an_effort_for_a_model_with_no_levels_is_refused_once_the_listing_is_read() {
    const NO_LEVELS_TOKEN: &str = r#"{"fake":true,"email":"nolevels@example.com","refresh":"fake-secret-value","listing":["gemini-4-neon-high:Gemini 4 Neon (High)","gemini-4-neon-xhigh:Gemini 4 Neon (XHigh)","gemini-plain:Gemini Plain"]}"#;
    let sandbox = Sandbox::new();
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    sandbox.prepare_profile("default");
    fs::create_dir_all(&dir).expect("create the kinds directory");
    fs::write(dir.join("grouped.json"), grouped_kind_json()).expect("write the grouped kind");
    let _service = start_service(&sandbox, &[]);
    import(&sandbox, "grouped", "alpha", NO_LEVELS_TOKEN);
    let alpha = account_id(&sandbox, "grouped", "alpha");
    main_workspace(&sandbox);
    // Reading the listing fills the cache the start checks.
    models_of(&sandbox, "grouped", &alpha, &[]);

    let outcome = sandbox.run(
        "default",
        &[
            "agent",
            "start",
            "grouped",
            "--workspace",
            "main",
            "--model",
            "gemini-plain",
            "--effort",
            "high",
        ],
    );
    assert!(
        !outcome.get_output().status.success(),
        "a refused start fails"
    );
    let output = outcome.get_output();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(text.contains("takes no effort"), "{text}");
}

#[test]
fn orchestrator_neon_accepts_xhigh_effort_while_carbon_and_argon_refuse_xhigh() {
    let sandbox = Sandbox::new();
    let dir = sandbox.profile_dir("default").join("agents").join("kinds");
    sandbox.prepare_profile("default");
    fs::create_dir_all(&dir).expect("create the kinds directory");
    fs::write(dir.join("grouped.json"), grouped_kind_json()).expect("write the grouped kind");
    let _service = start_service(&sandbox, &[]);
    import(&sandbox, "grouped", "alpha", GROUPED_TOKEN);
    let alpha = account_id(&sandbox, "grouped", "alpha");
    main_workspace(&sandbox);
    // Populate the model listing cache before starting sessions.
    models_of(&sandbox, "grouped", &alpha, &[]);

    // Orchestrator (Neon) has planner `gemini-4-neon` which offers `high` and `xhigh`.
    let neon_ok = sandbox.json_ok(
        "default",
        &[
            "agent",
            "start",
            "grouped",
            "--workspace",
            "main",
            "--model",
            "gemini-pro-orchestrator-neon",
            "--effort",
            "xhigh",
        ],
    );
    assert_eq!(
        neon_ok["model"].as_str(),
        Some("gemini-pro-orchestrator-neon"),
        "{neon_ok}"
    );
    assert_eq!(neon_ok["effort"].as_str(), Some("xhigh"), "{neon_ok}");

    // Carbon (`gemini-4-carbon`: medium/high) and Argon (`claude-opus-5-5`: low/high) must refuse `xhigh`.
    for variant in ["gemini-pro-orchestrator", "gemini-pro-orchestrator-argon"] {
        let outcome = sandbox.run(
            "default",
            &[
                "agent",
                "start",
                "grouped",
                "--workspace",
                "main",
                "--model",
                variant,
                "--effort",
                "xhigh",
            ],
        );
        assert!(
            !outcome.get_output().status.success(),
            "{variant} must refuse xhigh effort"
        );
        let output = outcome.get_output();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            text.contains("does not offer effort xhigh"),
            "unexpected error for {variant}: {text}"
        );
    }
}

#[test]
fn agent_models_pi_table_listing_is_read_back_after_a_restart_without_running_the_program() {
    let sandbox = Sandbox::new();
    let program = fake_agent_copy(&sandbox, "pi-agent");
    declare_pi_kind(&sandbox, "pi-listing", &program);
    let first = pi_service(&sandbox, &pi_table_fixture(), &[]);
    import(&sandbox, "pi-listing", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "pi-listing", "alpha");
    assert_eq!(ids(&models_of(&sandbox, "pi-listing", &alpha, &[])), PI_IDS);
    drop(first);

    let _second = pi_service(&sandbox, &pi_table_fixture(), &[]);
    let models = models_of(&sandbox, "pi-listing", &alpha, &[]);
    assert_eq!(ids(&models), PI_IDS, "{models}");
    assert_eq!(
        calls(&pi_runs(&sandbox)),
        1,
        "the listing kept on disk answers the restarted service: one run per program version"
    );
}

#[test]
fn agent_models_pi_table_failure_after_a_restart_keeps_the_last_good_list() {
    let sandbox = Sandbox::new();
    let program = fake_agent_copy(&sandbox, "pi-agent");
    declare_pi_kind(&sandbox, "pi-listing", &program);
    let first = pi_service(&sandbox, &pi_table_fixture(), &[]);
    import(&sandbox, "pi-listing", "alpha", ALPHA_TOKEN);
    let alpha = account_id(&sandbox, "pi-listing", "alpha");
    assert_eq!(ids(&models_of(&sandbox, "pi-listing", &alpha, &[])), PI_IDS);
    drop(first);

    // The program is a new version and its output has no table: the run fails, and the last good list stays.
    let touched = fs::File::options()
        .write(true)
        .open(&program)
        .expect("the program copy");
    touched
        .set_modified(SystemTime::now() + Duration::from_secs(3600))
        .expect("a new modified time");
    drop(touched);
    let _second = pi_service(&sandbox, &pi_preamble_only(&sandbox), &[]);
    let models = models_of(&sandbox, "pi-listing", &alpha, &[]);
    assert_eq!(ids(&models), PI_IDS, "{models}");
    assert_eq!(models["error"]["code"], "failed", "{models}");
    assert_eq!(
        calls(&pi_runs(&sandbox)),
        2,
        "the new version ran once, and its failure is kept for that version"
    );
}
