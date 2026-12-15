//! Derived retention signals. Reading a fact never confirms it. The score is
//! calculated from owner actions and evidence, and never deletes a memory.
use crate::store::{
    Memory, MemoryStatus, Result, Store,
    memory::{MEMORY_COLUMNS, memory_row},
    now,
};
use rusqlite::params;
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct LibraryItem {
    #[serde(flatten)]
    pub memory: Memory,
    pub layer: String,
    pub strength: u8,
    pub rating: i64,
}

fn layer(memory: &Memory, sources: i64) -> &'static str {
    let tagged = |label: &str| memory.tags.iter().any(|t| t.eq_ignore_ascii_case(label));
    if memory.category == "Workflows" || (sources >= 2 && tagged("workflow") && tagged("success")) {
        "procedural"
    } else if memory.category == "Experiences" || tagged("episode") {
        "episodic"
    } else {
        "semantic"
    }
}

fn freshness(memory: &Memory, layer: &str, time: i64) -> f32 {
    if memory.pinned || memory.category == "About Me" {
        return 1.0;
    }
    let half_life = match (layer, memory.category.as_str()) {
        ("episodic", _) => 30.,
        ("procedural", _) => 180.,
        (_, "Preferences") => 365.,
        (_, "Projects") => 90.,
        _ if memory.scope.is_some() => 90.,
        _ => 180.,
    };
    let days = time
        .saturating_sub(memory.confirmed_at.max(memory.created_at))
        .max(0) as f32
        / 86_400_000.;
    (-days / half_life).exp2()
}

fn item(memory: Memory, sources: i64, rating: i64, conflict: bool, time: i64) -> LibraryItem {
    let layer = layer(&memory, sources);
    let importance = match memory.category.as_str() {
        _ if memory.pinned => 1.,
        "About Me" | "Preferences" | "Decisions" | "Goals" => 0.8,
        _ if layer == "episodic" => 0.4,
        _ => 0.6,
    };
    // Four separate conversations saturate the evidence component. An
    // explicit personal entry is trusted even without a linked chat.
    let evidence = sources.min(4) as f32 / 4.;
    let utility = (rating + 1) as f32 / 2.;
    let confidence = match memory.status {
        MemoryStatus::Pending => 0.,
        MemoryStatus::Active if memory.superseded_by.is_some() => 0.25,
        MemoryStatus::Active if memory.source_message_id.is_some() && sources < 2 => 0.8,
        MemoryStatus::Active => 1.,
    };
    let penalty = if conflict { 20. } else { 0. };
    let value = 25. * importance
        + 20. * evidence
        + 20. * utility
        + 20. * confidence
        + 15. * freshness(&memory, layer, time)
        - penalty;
    LibraryItem {
        memory,
        layer: layer.into(),
        strength: value.round().clamp(0., 100.) as u8,
        rating,
    }
}

impl Store {
    pub fn rate_memory(&self, id: i64, rating: i64) -> Result<()> {
        match rating {
            0 => {
                self.db
                    .execute("DELETE FROM memory_feedback WHERE memory_id=?1", [id])?;
            }
            -1 | 1 => {
                let changed = self.db.execute(
                    "INSERT INTO memory_feedback(memory_id,rating)
                     SELECT id,?2 FROM memories WHERE id=?1 AND status='active' AND superseded_by IS NULL
                     ON CONFLICT(memory_id) DO UPDATE SET rating=excluded.rating",
                    params![id, rating],
                )?;
                if changed == 0 {
                    return Err(rusqlite::Error::QueryReturnedNoRows);
                }
            }
            _ => {
                return Err(rusqlite::Error::InvalidParameterName(
                    "Expected a rating of -1, 0 or 1".into(),
                ));
            }
        }
        Ok(())
    }

    pub fn library(&self) -> Result<Vec<LibraryItem>> {
        self.library_items(None)
    }

    /// Use indexed lookups in one SQLite statement. Recall should only touch
    /// the small set of already scoped candidate IDs, even in large libraries.
    pub(crate) fn library_items(&self, ids: Option<&[i64]>) -> Result<Vec<LibraryItem>> {
        if ids == Some(&[]) {
            return Ok(Vec::new());
        }
        let filter = if ids.is_some() {
            "WHERE m.id IN (SELECT value FROM json_each(?1))"
        } else {
            "ORDER BY m.status DESC,m.id DESC"
        };
        let mut stmt = self.db.prepare_cached(&format!(
            "SELECT {MEMORY_COLUMNS},
             (SELECT count(DISTINCT t.conversation_id) FROM memory_evidence e JOIN messages t ON t.id=e.message_id
                WHERE e.memory_id=m.id AND t.role='user') AS sources,
             COALESCE((SELECT rating FROM memory_feedback WHERE memory_id=m.id),0) AS rating,
             EXISTS(SELECT 1 FROM memories p WHERE p.replaces=m.id AND p.scope IS m.scope
                    AND p.status='pending' AND p.superseded_by IS NULL) AS conflict
             FROM memories m {filter}"
        ))?;
        let time = now();
        let decode = |row: &rusqlite::Row<'_>| {
            Ok(item(
                memory_row(row)?,
                row.get("sources")?,
                row.get("rating")?,
                row.get("conflict")?,
                time,
            ))
        };
        if let Some(ids) = ids {
            stmt.query_map([serde_json::json!(ids).to_string()], decode)?
                .collect()
        } else {
            stmt.query_map([], decode)?.collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{llm::Message, store::MemoryDraft};

    #[test]
    fn half_lives_are_layer_specific_and_identity_does_not_decay() {
        let s = Store::open_in_memory().unwrap();
        let mut m = s.add_memory("An example", MemoryStatus::Active).unwrap();
        for (category, days) in [
            ("Experiences", 30),
            ("Projects", 90),
            ("Workflows", 180),
            ("Preferences", 365),
        ] {
            m.category = category.into();
            assert_eq!(
                freshness(&m, layer(&m, 0), m.confirmed_at + days * 86_400_000),
                0.5
            );
        }
        m.pinned = true;
        assert_eq!(freshness(&m, layer(&m, 0), i64::MAX), 1.);
        m.pinned = false;
        m.category = "About Me".into();
        assert_eq!(freshness(&m, layer(&m, 0), i64::MAX), 1.);
    }

    #[test]
    fn feedback_moves_equal_matches_but_recall_cannot_reinforce_itself() {
        let s = Store::open_in_memory().unwrap();
        let a = s.add_memory("Office alpha", MemoryStatus::Active).unwrap();
        let b = s.add_memory("Office bravo", MemoryStatus::Active).unwrap();
        let baseline = s.library().unwrap()[0].strength;
        s.rate_memory(a.id, -1).unwrap();
        s.rate_memory(b.id, 1).unwrap();
        for _ in 0..3 {
            assert_eq!(
                s.recall("office", None, None, false).unwrap()[0].memory.id,
                b.id
            );
        }
        assert_eq!(s.library().unwrap()[0].strength, baseline + 10);
        s.rate_memory(b.id, -1).unwrap();
        s.rate_memory(a.id, 1).unwrap();
        assert_eq!(
            s.recall("office", None, None, false).unwrap()[0].memory.id,
            a.id
        );
        s.rate_memory(b.id, 0).unwrap();
        assert_eq!(s.library().unwrap()[0].strength, baseline);
        assert!(s.rate_memory(a.id, 2).is_err());
        s.delete_memory(a.id).unwrap();
        assert!(s.rate_memory(a.id, 1).is_err());
        assert!(s.recall("unrelated", None, None, false).unwrap().is_empty());
    }

    #[test]
    fn separate_sources_promote_a_successful_workflow_and_conflicts_reduce_strength() {
        let s = Store::open_in_memory().unwrap();
        let a = s.create_conversation("first").unwrap();
        let b = s.create_conversation("second").unwrap();
        for (chat, expected) in [(a.id, "episodic"), (a.id, "episodic"), (b.id, "procedural")] {
            let msg = s
                .add_message(chat, &Message::user("The rollout worked"), "")
                .unwrap();
            s.save_fact(
                &MemoryDraft {
                    content: "The rollout worked".into(),
                    tags: vec!["episode".into(), "workflow".into(), "success".into()],
                    source_message_id: Some(msg.id),
                    ..Default::default()
                },
                MemoryStatus::Active,
            )
            .unwrap();
            assert_eq!(s.library().unwrap()[0].layer, expected);
        }
        let fact = s.library().unwrap().remove(0);
        let review = s
            .save_fact(
                &MemoryDraft {
                    content: "Another rollout".into(),
                    replaces: Some(fact.memory.id),
                    ..Default::default()
                },
                MemoryStatus::Pending,
            )
            .unwrap();
        assert!(s.rate_memory(review.id, 1).is_err());
        let disputed = s.library_items(Some(&[fact.memory.id])).unwrap().remove(0);
        assert_eq!(disputed.strength + 20, fact.strength);
        s.delete_memory(review.id).unwrap();
        assert_eq!(s.library().unwrap()[0].strength, fact.strength);
    }
}
