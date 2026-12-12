use std::path::PathBuf;

use massorca_profile::{Profile, ProfileError, ensure_dir, local_socket_name};

fn no_env(_: &str) -> Option<String> {
    None
}

/// An environment lookup over fixed pairs; it owns its data, so no process state is touched.
fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
    let owned: Vec<(String, String)> = pairs
        .iter()
        .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
        .collect();
    move |key| {
        owned
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, value)| value.clone())
    }
}

/// The directory ADR 0004 names for this platform.
fn expected_default_home() -> PathBuf {
    let app_dir = if cfg!(target_os = "linux") {
        "massorca"
    } else {
        "MassOrca"
    };
    directories::BaseDirs::new()
        .expect("base directories")
        .data_dir()
        .join(app_dir)
}

fn resolve_in(home: &std::path::Path, name: Option<&str>) -> Profile {
    Profile::resolve_with(Some(home.to_path_buf()), name.map(str::to_owned), no_env)
        .expect("profile resolves")
}

#[test]
fn default_name_is_default_when_nothing_is_set() {
    let home = tempfile::tempdir().unwrap();
    assert_eq!(resolve_in(home.path(), None).name(), "default");
}

#[test]
fn environment_names_the_profile_without_an_argument() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::resolve_with(
        Some(home.path().to_path_buf()),
        None,
        env(&[("MASSORCA_PROFILE", "clean-test")]),
    )
    .unwrap();
    assert_eq!(profile.name(), "clean-test");
}

#[test]
fn argument_beats_environment_for_the_name() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("from-arg".to_owned()),
        env(&[("MASSORCA_PROFILE", "from-env")]),
    )
    .unwrap();
    assert_eq!(profile.name(), "from-arg");
}

#[test]
fn empty_environment_name_counts_as_unset() {
    let home = tempfile::tempdir().unwrap();
    let profile = Profile::resolve_with(
        Some(home.path().to_path_buf()),
        None,
        env(&[("MASSORCA_PROFILE", "")]),
    )
    .unwrap();
    assert_eq!(profile.name(), "default");
}

#[test]
fn invalid_names_are_rejected_from_arguments_and_environment() {
    let home = tempfile::tempdir().unwrap();
    let too_long = "a".repeat(33);
    let invalid = [
        "Default",
        "-lead",
        "_lead",
        "a/b",
        "a b",
        "a.b",
        "..",
        "é",
        too_long.as_str(),
    ];
    for name in invalid {
        let from_arg = Profile::resolve_with(
            Some(home.path().to_path_buf()),
            Some(name.to_owned()),
            no_env,
        );
        assert!(
            matches!(from_arg, Err(ProfileError::InvalidName { .. })),
            "argument {name:?}"
        );
        let from_env = Profile::resolve_with(
            Some(home.path().to_path_buf()),
            None,
            env(&[("MASSORCA_PROFILE", name)]),
        );
        assert!(
            matches!(from_env, Err(ProfileError::InvalidName { .. })),
            "environment {name:?}"
        );
    }
    let explicit_empty =
        Profile::resolve_with(Some(home.path().to_path_buf()), Some(String::new()), no_env);
    assert!(matches!(
        explicit_empty,
        Err(ProfileError::InvalidName { .. })
    ));
}

#[test]
fn valid_names_are_accepted() {
    let home = tempfile::tempdir().unwrap();
    let longest = "a".repeat(32);
    for name in ["a", "0", "work-2", "a_b", longest.as_str()] {
        assert_eq!(resolve_in(home.path(), Some(name)).name(), name);
    }
}

#[test]
fn environment_home_is_used_and_argument_wins() {
    let env_home = tempfile::tempdir().unwrap();
    let arg_home = tempfile::tempdir().unwrap();
    let env_path = env_home.path().to_str().unwrap();
    let from_env = Profile::resolve_with(None, None, env(&[("MASSORCA_HOME", env_path)])).unwrap();
    assert_eq!(from_env.home(), env_home.path());
    let from_arg = Profile::resolve_with(
        Some(arg_home.path().to_path_buf()),
        None,
        env(&[("MASSORCA_HOME", env_path)]),
    )
    .unwrap();
    assert_eq!(from_arg.home(), arg_home.path());
}

#[test]
fn default_home_is_the_platform_data_directory() {
    let profile = Profile::resolve_with(None, None, no_env).unwrap();
    assert_eq!(profile.home(), expected_default_home().as_path());
}

#[test]
fn empty_home_environment_counts_as_unset() {
    let profile = Profile::resolve_with(None, None, env(&[("MASSORCA_HOME", "")])).unwrap();
    assert_eq!(profile.home(), expected_default_home().as_path());
}

#[cfg(windows)]
#[test]
fn default_home_is_appdata_massorca_on_windows() {
    let appdata = std::env::var_os("APPDATA").expect("APPDATA is set on Windows");
    let profile = Profile::resolve_with(None, None, no_env).unwrap();
    assert_eq!(
        profile.home(),
        PathBuf::from(appdata).join("MassOrca").as_path()
    );
}

#[test]
fn relative_home_is_made_absolute() {
    let profile =
        Profile::resolve_with(Some(PathBuf::from("relative-home")), None, no_env).unwrap();
    assert!(profile.home().is_absolute());
    assert!(profile.home().ends_with("relative-home"));
}

#[test]
fn empty_home_argument_is_rejected() {
    let error = Profile::resolve_with(Some(PathBuf::new()), None, no_env).unwrap_err();
    assert!(matches!(error, ProfileError::InvalidHome { .. }));
}

#[test]
fn layout_paths_live_under_the_profile_directory() {
    let home = tempfile::tempdir().unwrap();
    let profile = resolve_in(home.path(), Some("work"));
    let dir = home.path().join("profiles").join("work");
    assert_eq!(profile.home(), home.path());
    assert_eq!(profile.dir(), dir.as_path());
    assert_eq!(profile.lock_path(), dir.join("service.lock"));
    assert_eq!(profile.info_path(), dir.join("service.json"));
    assert_eq!(profile.store_path(), dir.join("store.sqlite3"));
    assert_eq!(profile.logs_dir(), dir.join("logs"));
    assert_eq!(profile.extensions_dir(), dir.join("extensions"));
    assert_eq!(profile.socket_path(), dir.join("service.sock"));
}

#[test]
fn ensure_dir_creates_profile_and_logs_but_not_extensions() {
    let home = tempfile::tempdir().unwrap();
    let profile = resolve_in(home.path(), Some("work"));
    ensure_dir(&profile).unwrap();
    assert!(profile.dir().is_dir());
    assert!(profile.logs_dir().is_dir());
    assert!(!profile.extensions_dir().exists());
}

#[test]
fn pipe_name_is_stable_for_a_known_profile_directory() {
    #[cfg(windows)]
    let (home, expected) = (
        r"C:\massorca-test-home",
        "massorca-default-2c917d05fb1ec5cb",
    );
    #[cfg(not(windows))]
    let (home, expected) = ("/massorca-test-home", "massorca-default-aeac31973ed16dc3");
    let profile = Profile::resolve_with(Some(PathBuf::from(home)), None, no_env).unwrap();
    assert_eq!(profile.pipe_name(), expected);
}

#[test]
fn different_homes_give_different_pipe_names() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let name_first = resolve_in(first.path(), None).pipe_name();
    let name_second = resolve_in(second.path(), None).pipe_name();
    assert_ne!(name_first, name_second);
    assert_eq!(name_first, resolve_in(first.path(), None).pipe_name());
    assert!(name_first.starts_with("massorca-default-"));
    assert_eq!(name_first.len(), "massorca-default-".len() + 16);
}

/// The pipe name of a profile whose home is `home`, as given.
fn pipe_name_in(home: &str) -> String {
    Profile::resolve_with(Some(PathBuf::from(home)), None, no_env)
        .unwrap()
        .pipe_name()
}

#[cfg(windows)]
#[test]
fn windows_pipe_name_ignores_case_and_separator_spelling() {
    let spellings = [
        r"C:\Users\Ana\AppData\Roaming\MassOrca",
        r"c:\users\ana\appdata\roaming\massorca",
        "C:/Users/Ana/AppData/Roaming/MassOrca",
        "c:/USERS\\ana/AppData\\roaming/MassOrca/",
        r"\\?\C:\Users\Ana\AppData\Roaming\MassOrca",
        r"\\?\c:\users\ana\appdata\roaming\massorca",
    ];
    let expected = pipe_name_in(spellings[0]);
    for spelling in spellings {
        assert_eq!(pipe_name_in(spelling), expected, "spelling {spelling:?}");
    }
}

#[cfg(windows)]
#[test]
fn windows_pipe_name_treats_unc_verbatim_and_plain_spellings_alike() {
    let expected = pipe_name_in(r"\\server\Share\MassOrca");
    assert_eq!(pipe_name_in(r"\\?\UNC\server\share\massorca"), expected);
    assert_eq!(pipe_name_in("//SERVER/share/massorca"), expected);
}

#[cfg(not(windows))]
#[test]
fn unix_pipe_name_keeps_the_case_of_the_home() {
    assert_ne!(
        pipe_name_in("/Work/massorca"),
        pipe_name_in("/work/massorca")
    );
}

#[test]
fn endpoint_name_is_available_for_a_short_home() {
    let home = tempfile::tempdir().unwrap();
    let profile = resolve_in(home.path(), None);
    assert!(local_socket_name(&profile).is_ok());
}

#[cfg(unix)]
#[test]
fn unix_socket_path_must_fit_sun_path() {
    // The socket path is the home plus "/profiles/default/service.sock" (30 bytes).
    // 103 bytes is the longest path that still leaves room for the NUL terminator.
    let fits = Profile::resolve_with(
        Some(PathBuf::from(format!("/{}", "h".repeat(72)))),
        None,
        no_env,
    )
    .unwrap();
    assert_eq!(fits.socket_path().as_os_str().len(), 103);
    assert!(local_socket_name(&fits).is_ok());

    let too_long = Profile::resolve_with(
        Some(PathBuf::from(format!("/{}", "h".repeat(73)))),
        None,
        no_env,
    )
    .unwrap();
    assert_eq!(too_long.socket_path().as_os_str().len(), 104);
    let error = local_socket_name(&too_long).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert!(error.to_string().contains("104 bytes"), "{error}");
}

#[cfg(unix)]
#[test]
fn the_profile_directory_is_private_even_when_it_already_existed() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().expect("a temporary home");
    let profile = Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("default".to_owned()),
        no_env,
    )
    .expect("the profile resolves");
    std::fs::create_dir_all(profile.dir()).expect("the directory exists");
    std::fs::set_permissions(profile.dir(), std::fs::Permissions::from_mode(0o755))
        .expect("a permissive directory");

    ensure_dir(&profile).expect("the directory is prepared");

    let mode = std::fs::metadata(profile.dir())
        .expect("its metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o700);
}

#[cfg(unix)]
#[test]
fn the_socket_file_is_readable_only_by_its_owner() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().expect("a temporary home");
    let profile = Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("default".to_owned()),
        no_env,
    )
    .expect("the profile resolves");
    ensure_dir(&profile).expect("the directory is prepared");
    std::fs::write(profile.socket_path(), b"").expect("a file at the socket path");

    massorca_profile::restrict_socket(&profile).expect("the socket is restricted");

    let mode = std::fs::metadata(profile.socket_path())
        .expect("its metadata")
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn open_desktop_dir_allows_existing_desktop_browser_contents() {
    let home = tempfile::tempdir().expect("a temporary home");
    let profile = Profile::resolve_with(
        Some(home.path().to_path_buf()),
        Some("default".to_owned()),
        no_env,
    )
    .expect("the profile resolves");

    let desktop = massorca_profile::open_desktop_dir(&profile).expect("desktop dir opens");
    let browser_cache = profile
        .desktop_dir()
        .join("browser")
        .join("EBWebView")
        .join("Default")
        .join("Cache");
    std::fs::create_dir_all(&browser_cache).expect("browser cache created");
    std::fs::write(browser_cache.join("index"), b"ok").expect("cache file written");
    drop(desktop);

    ensure_dir(&profile).expect("profile stays valid");
    drop(massorca_profile::open_desktop_dir(&profile).expect("desktop dir reopens"));
}

#[test]
fn desktop_browser_dir_is_isolated_per_profile_and_restart_safe() {
    let home = tempfile::tempdir().expect("a temporary home");
    let default_profile = resolve_in(home.path(), None);
    let work_profile = resolve_in(home.path(), Some("work"));

    assert_ne!(
        default_profile.desktop_browser_dir(),
        work_profile.desktop_browser_dir()
    );
    assert_eq!(
        work_profile.desktop_browser_dir(),
        work_profile.desktop_dir().join("browser")
    );

    let first = massorca_profile::ensure_desktop_browser_dir(&work_profile)
        .expect("browser directory is created");
    assert!(first.is_dir());

    // Simulate WebView engine files persisted across restarts.
    let marker = first.join("Cookies");
    std::fs::write(&marker, b"session=abc").expect("cookie file written");

    let second = massorca_profile::ensure_desktop_browser_dir(&work_profile)
        .expect("re-opening an existing browser directory succeeds");
    assert_eq!(first, second);
    assert_eq!(
        std::fs::read(&marker).expect("cookie file preserved"),
        b"session=abc"
    );
}

#[test]
fn ensure_desktop_browser_dir_rejects_non_directory_at_browser_path() {
    let home = tempfile::tempdir().expect("a temporary home");
    let profile = resolve_in(home.path(), Some("work"));
    massorca_profile::open_desktop_dir(&profile).expect("desktop directory created");
    std::fs::write(profile.desktop_browser_dir(), b"not-a-dir").expect("file placed");

    let err = massorca_profile::ensure_desktop_browser_dir(&profile)
        .expect_err("a file at the browser data path must be rejected");
    assert!(matches!(
        err,
        massorca_profile::RootAccessError::UnsafeLocation { .. }
    ));
}
