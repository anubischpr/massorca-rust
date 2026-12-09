use std::collections::HashMap;

use rusqlite::{Connection, Row, params};

use crate::error::StoreError;
use crate::store::Store;

/// One row of `bots`. At most one bot per team has `lead` set; the schema enforces it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotRow {
    pub id: String,
    pub team_id: String,
    pub name: String,
    pub job: String,
    pub kind: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub lead: bool,
    pub created_at: i64,
}

const SELECT_BOTS: &str =
    "SELECT id, team_id, name, job, kind, model, effort, lead, created_at FROM bots";

fn bot_from_row(row: &Row<'_>) -> rusqlite::Result<BotRow> {
    Ok(BotRow {
        id: row.get("id")?,
        team_id: row.get("team_id")?,
        name: row.get("name")?,
        job: row.get("job")?,
        kind: row.get("kind")?,
        model: row.get("model")?,
        effort: row.get("effort")?,
        lead: row.get("lead")?,
        created_at: row.get("created_at")?,
    })
}

impl Store {
    /// Inserts a bot. A name taken in its team, or a second lead, is `StoreError::Conflict`.
    pub fn insert_bot(&self, row: &BotRow) -> Result<(), StoreError> {
        insert_bot_row(&self.lock(), row)
    }

    pub fn get_bot(&self, id: &str) -> Result<Option<BotRow>, StoreError> {
        self.query_optional(&format!("{SELECT_BOTS} WHERE id = ?1"), [id], bot_from_row)
    }

    pub fn find_bot_by_name(
        &self,
        team_id: &str,
        name: &str,
    ) -> Result<Option<BotRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_BOTS} WHERE team_id = ?1 AND name = ?2"),
            [team_id, name],
            bot_from_row,
        )
    }

    pub fn find_lead_bot(&self, team_id: &str) -> Result<Option<BotRow>, StoreError> {
        self.query_optional(
            &format!("{SELECT_BOTS} WHERE team_id = ?1 AND lead = 1"),
            [team_id],
            bot_from_row,
        )
    }

    /// The bots of one team, in creation order.
    pub fn list_bots(&self, team_id: &str) -> Result<Vec<BotRow>, StoreError> {
        self.query_all(
            &format!("{SELECT_BOTS} WHERE team_id = ?1 ORDER BY created_at, id"),
            [team_id],
            bot_from_row,
        )
    }

    /// Changes a bot's name, job, kind, model, effort and lead flag. Returns whether a row changed.
    pub fn update_bot(&self, row: &BotRow) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE bots SET name = ?2, job = ?3, kind = ?4, model = ?5, effort = ?6, lead = ?7 WHERE id = ?1",
            params![
                row.id,
                row.name,
                row.job,
                row.kind,
                row.model,
                row.effort,
                row.lead
            ],
        )?;
        Ok(changed > 0)
    }

    /// Deletes a bot. Returns whether a row was removed. Its tasks keep no bot.
    pub fn delete_bot(&self, id: &str) -> Result<bool, StoreError> {
        let removed = self
            .lock()
            .execute("DELETE FROM bots WHERE id = ?1", [id])?;
        Ok(removed > 0)
    }

    /// Reads one bot's character name.
    pub fn bot_character(&self, bot_id: &str) -> Result<Option<String>, StoreError> {
        self.query_optional(
            "SELECT character FROM bots WHERE id = ?1",
            [bot_id],
            |row| row.get("character"),
        )
    }

    /// Reads the character name of every bot in `team_id`, keyed by bot id.
    pub fn team_bot_characters(
        &self,
        team_id: &str,
    ) -> Result<HashMap<String, String>, StoreError> {
        let rows: Vec<(String, String)> = self.query_all(
            "SELECT id, character FROM bots WHERE team_id = ?1",
            [team_id],
            |row| Ok((row.get("id")?, row.get("character")?)),
        )?;
        Ok(rows.into_iter().collect())
    }

    /// Updates one bot's character name. Returns whether a row changed.
    pub fn set_bot_character(&self, bot_id: &str, character: &str) -> Result<bool, StoreError> {
        let changed = self.lock().execute(
            "UPDATE bots SET character = ?2 WHERE id = ?1",
            params![bot_id, character],
        )?;
        Ok(changed > 0)
    }
}

pub(crate) fn insert_bot_row(connection: &Connection, row: &BotRow) -> Result<(), StoreError> {
    insert_bot_row_with_character(connection, row, "triangle")
}

pub(crate) fn insert_bot_row_with_character(
    connection: &Connection,
    row: &BotRow,
    character: &str,
) -> Result<(), StoreError> {
    connection.execute(
        "INSERT INTO bots (id, team_id, name, job, kind, model, effort, lead, created_at, character) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            row.id,
            row.team_id,
            row.name,
            row.job,
            row.kind,
            row.model,
            row.effort,
            row.lead,
            row.created_at,
            character
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::teams::TeamRow;

    fn store_with_team(team_character: &str) -> Store {
        let store = Store::open_in_memory().expect("in-memory store");
        store
            .insert_team(&TeamRow {
                id: "team-1".into(),
                name: "Platform".into(),
                purpose: String::new(),
                character: team_character.into(),
                access: "full".into(),
                workspaces: false,
                created_at: 1,
            })
            .expect("insert team");
        store
    }

    fn bot_row(id: &str, name: &str) -> BotRow {
        BotRow {
            id: id.into(),
            team_id: "team-1".into(),
            name: name.into(),
            job: "Reviews".into(),
            kind: "claude".into(),
            model: None,
            effort: None,
            lead: false,
            created_at: 10,
        }
    }

    #[test]
    fn bot_character_persists_independently_of_team_and_survives_update_bot() {
        let store = store_with_team("square");
        let mut row = bot_row("bot-1", "Nora");
        store
            .insert_bot_with_details(&row, &["review".into()], "hexagon")
            .expect("insert bot with character");

        assert_eq!(
            store.bot_character("bot-1").unwrap().as_deref(),
            Some("hexagon")
        );
        assert_eq!(
            store
                .team_bot_characters("team-1")
                .unwrap()
                .get("bot-1")
                .map(String::as_str),
            Some("hexagon")
        );

        assert!(store.set_bot_character("bot-1", "diamond").unwrap());
        assert_eq!(
            store.bot_character("bot-1").unwrap().as_deref(),
            Some("diamond")
        );

        // Updating non-character bot fields must never overwrite or reset `bots.character`.
        row.name = "Lucia".into();
        row.job = "Architecture".into();
        assert!(store.update_bot(&row).unwrap());
        assert_eq!(
            store.bot_character("bot-1").unwrap().as_deref(),
            Some("diamond")
        );
        assert_eq!(
            store.get_team("team-1").unwrap().unwrap().character,
            "square"
        );
    }
}
