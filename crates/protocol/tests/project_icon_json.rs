//! Project icons (decision 0091): their wire shape, their checks and their stored form.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use massorca_protocol::capabilities;
use massorca_protocol::methods::projects::{
    self, IconColor, IconOrigin, Project, ProjectAddParams, ProjectIcon, ProjectIconSource,
    ProjectKind, ProjectUpdateParams,
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::fmt::Debug;

/// Checks that `value` serializes to `expected` and that `expected` decodes back to `value`.
fn assert_wire<T>(value: &T, expected: &Value)
where
    T: Serialize + DeserializeOwned + Debug + PartialEq,
{
    assert_eq!(&serde_json::to_value(value).expect("serializes"), expected);
    let decoded: T = serde_json::from_value(expected.clone()).expect("deserializes");
    assert_eq!(&decoded, value);
}

fn png_bytes() -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(b"filler");
    bytes
}

fn webp_bytes() -> Vec<u8> {
    let mut bytes = b"RIFF".to_vec();
    bytes.extend_from_slice(&[0, 0, 0, 0]);
    bytes.extend_from_slice(b"WEBPVP8 ");
    bytes
}

fn png_data_url(bytes: &[u8]) -> String {
    format!("data:image/png;base64,{}", STANDARD.encode(bytes))
}

fn webp_data_url() -> String {
    format!("data:image/webp;base64,{}", STANDARD.encode(webp_bytes()))
}

fn upload(src: String) -> ProjectIcon {
    ProjectIcon::Image {
        src,
        source: ProjectIconSource::Upload,
        origin: None,
        label: None,
    }
}

#[test]
fn each_icon_kind_has_the_documented_wire_shape() {
    assert_wire(
        &ProjectIcon::Emoji {
            emoji: "🚀".to_owned(),
        },
        &json!({ "type": "emoji", "emoji": "🚀" }),
    );
    assert_wire(
        &ProjectIcon::Lucide {
            name: "Rocket".to_owned(),
            color: None,
        },
        &json!({ "type": "lucide", "name": "Rocket" }),
    );
    assert_wire(
        &ProjectIcon::Image {
            src: png_data_url(&png_bytes()),
            source: ProjectIconSource::Upload,
            origin: None,
            label: Some("logo.png".to_owned()),
        },
        &json!({
            "type": "image",
            "src": png_data_url(&png_bytes()),
            "source": "upload",
            "label": "logo.png"
        }),
    );
}

#[test]
fn project_add_params_and_projects_carry_an_icon_only_when_it_is_set() {
    let bare = ProjectAddParams {
        path: "/repos/app".to_owned(),
        name: None,
        kind: None,
        workspaces_root: None,
        icon: None,
    };
    assert_wire(&bare, &json!({ "path": "/repos/app" }));
    assert_wire(
        &ProjectAddParams {
            icon: Some(ProjectIcon::Emoji {
                emoji: "🚀".to_owned(),
            }),
            ..bare
        },
        &json!({
            "path": "/repos/app",
            "icon": { "type": "emoji", "emoji": "🚀" }
        }),
    );

    let without = json!({
        "id": "p-1",
        "kind": "git",
        "path": "/repos/app",
        "name": "app",
        "workspaces_root": "/repos/app-workspaces",
        "added_at_ms": 1
    });
    let project: Project = serde_json::from_value(without.clone()).expect("a project without icon");
    assert_eq!(project.icon, None);
    assert_eq!(serde_json::to_value(&project).expect("serializes"), without);
    assert_eq!(project.kind, ProjectKind::Git);
}

#[test]
fn an_icon_is_normalized_to_its_trimmed_text() {
    assert_eq!(
        ProjectIcon::Emoji {
            emoji: "  🚀 ".to_owned()
        }
        .normalized(),
        Ok(ProjectIcon::Emoji {
            emoji: "🚀".to_owned()
        })
    );
    assert!(
        ProjectIcon::Emoji {
            emoji: "   ".to_owned()
        }
        .normalized()
        .is_err()
    );
    // An emoji is at most 16 UTF-16 units.
    assert!(
        ProjectIcon::Emoji {
            emoji: "a".repeat(16)
        }
        .normalized()
        .is_ok()
    );
    assert!(
        ProjectIcon::Emoji {
            emoji: "a".repeat(17)
        }
        .normalized()
        .is_err()
    );
    assert_eq!(
        ProjectIcon::Lucide {
            name: " Rocket ".to_owned(),
            color: None,
        }
        .normalized(),
        Ok(ProjectIcon::Lucide {
            name: "Rocket".to_owned(),
            color: None,
        })
    );
    let long = "a".repeat(41);
    for name in ["", "1Rocket", "rocket-ship", long.as_str()] {
        let icon = ProjectIcon::Lucide {
            name: name.to_owned(),
            color: None,
        };
        assert!(icon.normalized().is_err(), "{name:?} is not a Lucide name");
    }
}

#[test]
fn an_image_icon_must_be_an_image_of_its_source_and_size() {
    assert!(upload(png_data_url(&png_bytes())).normalized().is_ok());
    // An upload is a PNG; a file icon may also be a WebP.
    assert!(upload(webp_data_url()).normalized().is_err());
    let file = ProjectIcon::Image {
        src: webp_data_url(),
        source: ProjectIconSource::File,
        origin: None,
        label: None,
    };
    assert!(file.normalized().is_ok());
    // The data must be the image format its prefix names.
    assert!(
        upload(format!(
            "data:image/png;base64,{}",
            STANDARD.encode(b"not a png")
        ))
        .normalized()
        .is_err()
    );
    assert!(
        upload("https://example.com/icon.png".to_owned())
            .normalized()
            .is_err()
    );
    // 256 KiB of image is the limit, before base64.
    let mut at_limit = png_bytes();
    at_limit.resize(256 * 1024, 0);
    assert!(upload(png_data_url(&at_limit)).normalized().is_ok());
    let mut over_limit = png_bytes();
    over_limit.resize(256 * 1024 + 1, 0);
    assert!(upload(png_data_url(&over_limit)).normalized().is_err());
}

#[test]
fn an_image_is_built_from_the_bytes_of_a_png_or_webp_file() {
    assert_eq!(
        ProjectIcon::image_from_bytes(
            ProjectIconSource::File,
            &webp_bytes(),
            Some("public/favicon.webp".to_owned())
        ),
        Ok(ProjectIcon::Image {
            src: webp_data_url(),
            source: ProjectIconSource::File,
            origin: None,
            label: Some("public/favicon.webp".to_owned()),
        })
    );
    assert!(ProjectIcon::image_from_bytes(ProjectIconSource::Upload, &webp_bytes(), None).is_err());
    assert!(ProjectIcon::image_from_bytes(ProjectIconSource::File, b"plain text", None).is_err());
}

#[test]
fn a_stored_icon_round_trips_through_its_json() {
    let icon = ProjectIcon::Lucide {
        name: "Rocket".to_owned(),
        color: Some(IconColor::Usage3),
    };
    let stored = icon.to_stored().expect("stores");
    assert_eq!(ProjectIcon::from_stored(&stored), Some(icon));
    assert_eq!(ProjectIcon::from_stored("not json"), None);
}

#[test]
fn the_label_is_trimmed_and_capped_at_eighty_characters() {
    let icon = ProjectIcon::Image {
        src: png_data_url(&png_bytes()),
        source: ProjectIconSource::Upload,
        origin: None,
        label: Some(format!("  {}  ", "x".repeat(100))),
    };
    match icon.normalized() {
        Ok(ProjectIcon::Image { label, .. }) => assert_eq!(label, Some("x".repeat(80))),
        other => panic!("the label is kept: {other:?}"),
    }
}

#[test]
fn project_update_params_tell_an_absent_icon_from_a_null_one() {
    assert_wire(
        &ProjectUpdateParams {
            project: "app".to_owned(),
            name: None,
            icon: None,
            refresh_icon: false,
        },
        &json!({ "project": "app" }),
    );
    assert_wire(
        &ProjectUpdateParams {
            project: "app".to_owned(),
            name: None,
            icon: Some(None),
            refresh_icon: false,
        },
        &json!({ "project": "app", "icon": null }),
    );
    assert_wire(
        &ProjectUpdateParams {
            project: "app".to_owned(),
            name: None,
            icon: Some(Some(ProjectIcon::Emoji {
                emoji: "🚀".to_owned(),
            })),
            refresh_icon: false,
        },
        &json!({ "project": "app", "icon": { "type": "emoji", "emoji": "🚀" } }),
    );
}

#[test]
fn the_update_method_and_its_capability_are_named_as_documented() {
    assert_eq!(projects::UPDATE, "project.update");
    assert_eq!(capabilities::PROJECT_UPDATE, "project-update/1");
}

#[test]
fn a_lucide_icon_without_a_colour_keeps_the_json_it_had() {
    assert_wire(
        &ProjectIcon::Lucide {
            name: "Rocket".to_owned(),
            color: None,
        },
        &json!({ "type": "lucide", "name": "Rocket" }),
    );
    assert_wire(
        &ProjectIcon::Lucide {
            name: "Rocket".to_owned(),
            color: Some(IconColor::Neutral),
        },
        &json!({ "type": "lucide", "name": "Rocket", "color": "neutral" }),
    );
}

#[test]
fn each_lucide_colour_is_its_token_on_the_wire() {
    let tokens = [
        (IconColor::Usage1, "usage-1"),
        (IconColor::Usage2, "usage-2"),
        (IconColor::Usage3, "usage-3"),
        (IconColor::Usage4, "usage-4"),
        (IconColor::Usage5, "usage-5"),
        (IconColor::Usage6, "usage-6"),
        (IconColor::Neutral, "neutral"),
    ];
    for (color, token) in tokens {
        let icon = ProjectIcon::Lucide {
            name: "Folder".to_owned(),
            color: Some(color),
        };
        assert_wire(
            &icon,
            &json!({ "type": "lucide", "name": "Folder", "color": token }),
        );
        assert_eq!(color.token(), token);
        assert_eq!(IconColor::from_token(token), Some(color));
        assert!(icon.normalized().is_ok(), "{token} is a colour");
    }
    assert_eq!(IconColor::from_token("usage-7"), None);
    assert_eq!(IconColor::from_token("#ff0000"), None);
}

#[test]
fn an_unknown_lucide_colour_token_is_refused_by_validation() {
    // A token from a newer peer still decodes, so validation can refuse it with the usual message.
    let icon: ProjectIcon = serde_json::from_value(json!({
        "type": "lucide",
        "name": "Folder",
        "color": "usage-9"
    }))
    .expect("a newer colour token decodes");
    assert_eq!(
        icon,
        ProjectIcon::Lucide {
            name: "Folder".to_owned(),
            color: Some(IconColor::Unknown),
        }
    );
    assert!(icon.normalized().is_err(), "an unknown colour is refused");
}

#[test]
fn an_avatar_is_a_file_icon_with_origin_avatar_so_older_clients_still_read_it() {
    let avatar =
        ProjectIcon::avatar_from_bytes(&png_bytes(), Some("github.com/example-owner".to_owned()))
            .expect("a PNG avatar");
    assert_wire(
        &avatar,
        &json!({
            "type": "image",
            "src": png_data_url(&png_bytes()),
            "source": "file",
            "origin": "avatar",
            "label": "github.com/example-owner"
        }),
    );
    assert!(avatar.is_detected());
    assert!(avatar.normalized().is_ok());
    // An avatar is a PNG or a WebP, as a file icon is; the data must match its prefix.
    assert!(ProjectIcon::avatar_from_bytes(&webp_bytes(), None).is_ok());
    assert!(ProjectIcon::avatar_from_bytes(b"plain text", None).is_err());
}

#[test]
fn an_origin_is_only_an_avatar_of_a_file_icon_and_an_unknown_origin_is_refused() {
    let with_origin = |source, origin| ProjectIcon::Image {
        src: png_data_url(&png_bytes()),
        source,
        origin,
        label: None,
    };
    assert!(
        with_origin(ProjectIconSource::File, Some(IconOrigin::Avatar))
            .normalized()
            .is_ok()
    );
    assert!(
        with_origin(ProjectIconSource::Upload, Some(IconOrigin::Avatar))
            .normalized()
            .is_err()
    );
    assert!(
        with_origin(ProjectIconSource::File, Some(IconOrigin::Unknown))
            .normalized()
            .is_err()
    );
    let newer: ProjectIcon = serde_json::from_value(json!({
        "type": "image",
        "src": png_data_url(&png_bytes()),
        "source": "file",
        "origin": "remote"
    }))
    .expect("a newer origin decodes");
    assert!(matches!(
        newer,
        ProjectIcon::Image {
            origin: Some(IconOrigin::Unknown),
            ..
        }
    ));
    assert!(newer.normalized().is_err(), "an unknown origin is refused");
}

#[test]
fn a_source_from_a_newer_peer_decodes_as_unknown_and_is_refused() {
    let icon: ProjectIcon = serde_json::from_value(json!({
        "type": "image",
        "src": png_data_url(&png_bytes()),
        "source": "remote"
    }))
    .expect("a newer source decodes");
    assert!(matches!(
        icon,
        ProjectIcon::Image {
            source: ProjectIconSource::Unknown,
            ..
        }
    ));
    assert!(
        !icon.is_detected(),
        "an icon of a source this build does not know is kept as the user's"
    );
    assert!(icon.normalized().is_err(), "an unknown source is refused");
}

#[test]
fn only_a_file_icon_counts_as_detected() {
    let image = |source| ProjectIcon::Image {
        src: png_data_url(&png_bytes()),
        source,
        origin: None,
        label: None,
    };
    assert!(image(ProjectIconSource::File).is_detected());
    assert!(!image(ProjectIconSource::Upload).is_detected());
    assert!(
        !ProjectIcon::Emoji {
            emoji: "🚀".to_owned()
        }
        .is_detected()
    );
    assert!(
        !ProjectIcon::Lucide {
            name: "Rocket".to_owned(),
            color: None,
        }
        .is_detected()
    );
}

#[test]
fn project_update_params_ask_for_a_refresh_only_when_they_say_so() {
    assert_wire(
        &ProjectUpdateParams {
            project: "app".to_owned(),
            name: None,
            icon: None,
            refresh_icon: false,
        },
        &json!({ "project": "app" }),
    );
    assert_wire(
        &ProjectUpdateParams {
            project: "app".to_owned(),
            name: None,
            icon: None,
            refresh_icon: true,
        },
        &json!({ "project": "app", "refresh_icon": true }),
    );
}

#[test]
fn the_refresh_capability_is_named_as_documented() {
    assert_eq!(capabilities::PROJECT_ICON_REFRESH, "project-icon-refresh/1");
}
