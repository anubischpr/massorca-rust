use super::{
    SavedForward, SavedForwardError, SavedForwardFile, check, sort_entries, with_added, without,
};

fn forward(local: u16, remote: u16) -> SavedForward {
    SavedForward { local, remote }
}

#[test]
fn a_saved_forward_needs_a_fixed_local_port_and_a_remote_port() {
    // A restored forward keeps its local port, so port 0 (any free port) cannot be saved.
    assert!(matches!(
        check(&forward(0, 3000)),
        Err(SavedForwardError::Refused(_))
    ));
    assert!(matches!(
        check(&forward(3000, 0)),
        Err(SavedForwardError::Refused(_))
    ));
    assert!(check(&forward(3000, 3000)).is_ok());
    assert!(check(&forward(3001, 3000)).is_ok());
}

#[test]
fn a_host_saves_one_forward_per_local_port_and_keeps_them_in_order() {
    let saved = with_added("srv", &[], forward(3000, 3000)).expect("saved");
    let saved = with_added("srv", &saved, forward(5173, 5173)).expect("saved");
    assert_eq!(saved, vec![forward(3000, 3000), forward(5173, 5173)]);

    let refused = with_added("srv", &saved, forward(3000, 8080)).expect_err("the port is taken");
    assert!(
        matches!(&refused, SavedForwardError::Exists { host, local: 3000 } if host == "srv"),
        "{refused:?}"
    );
}

#[test]
fn removing_a_saved_forward_keeps_the_others_in_order() {
    let saved = vec![forward(3000, 3000), forward(5173, 5173), forward(8080, 80)];

    let after = without("srv", &saved, 5173).expect("removed");

    assert_eq!(after, vec![forward(3000, 3000), forward(8080, 80)]);
}

#[test]
fn removing_a_local_port_the_host_saves_nothing_on_is_refused() {
    let saved = vec![forward(3000, 3000)];

    let refused = without("srv", &saved, 4000).expect_err("nothing is saved there");

    assert!(
        matches!(&refused, SavedForwardError::NotSaved { host, local: 4000 } if host == "srv"),
        "{refused:?}"
    );
}

#[test]
fn the_file_holds_a_forward_list_and_a_file_without_one_holds_none() {
    let file = SavedForwardFile {
        forwards: vec![forward(3000, 3000)],
    };

    let json = serde_json::to_string(&file).expect("encoded");

    assert_eq!(json, r#"{"forwards":[{"local":3000,"remote":3000}]}"#);
    let empty: SavedForwardFile = serde_json::from_str("{}").expect("a file without the key");
    assert!(empty.forwards.is_empty());
    let read: SavedForwardFile = serde_json::from_str(&json).expect("read back");
    assert_eq!(read.forwards, vec![forward(3000, 3000)]);
}

#[test]
fn a_tampered_file_refuses_a_zero_port_and_a_repeated_local_port_and_keeps_the_rest() {
    let sorted = sort_entries(&[
        forward(0, 3000),
        forward(3000, 3000),
        forward(3000, 4000),
        forward(5173, 5173),
    ]);

    assert_eq!(sorted.valid, vec![forward(3000, 3000), forward(5173, 5173)]);
    assert_eq!(sorted.refused.len(), 2, "{sorted:?}");
    assert_eq!(sorted.refused[0].forward, forward(0, 3000));
    assert!(sorted.refused[0].reason.contains("above 0"), "{sorted:?}");
    assert_eq!(sorted.refused[1].forward, forward(3000, 4000));
    assert!(
        sorted.refused[1].reason.contains("already used"),
        "{sorted:?}"
    );
}
