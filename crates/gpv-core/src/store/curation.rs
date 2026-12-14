//! Curation persisted in the durable base (slice S2.5: CUR01–CUR05 on
//! disk, DSK01).
//!
//! The rules are those of the in-memory reference model
//! ([`crate::curation`]): nothing is merged physically, no identifier is
//! reassigned, every operation carries the generation it was prepared on
//! and fails if stale, and publishes one generation with one entry of the
//! hash-chained journal.
//!
//! On disk, an operation writes a small head segment and never rewrites
//! an existing one (DSK01): mutable state lives in `cur_*` tables whose
//! values start with the generation that wrote them; a read takes, for
//! each key, the latest value over all segments, and compaction keeps it.
//! Opening a base replays nothing (G08).

// Derogation (DQ01 applies to the model): counters and small sizes below.
#![allow(clippy::arithmetic_side_effects)]

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::io::Read;

use sha2::{Digest, Sha256};

use super::codec::{Cursor, put_str, put_varint};
use super::{Base, EVENT, LINK, PLAYER, StoreError, StorePolicy, be};
use crate::catalog::{Catalog, GameId, ImportPolicy, SourceId, SourceMeta, VersionId};
use crate::curation::{
    Actor, Alias, AliasKind, Color, CurationOp, Entity, EventId, JournalEntry, Link, LinkId,
    LinkKind, LinkScope, PlayerId, Uniqueness, entry_hash,
};
use crate::meta::{ExternalId, normalize_name};

/// Identifiers created by one curation operation ([`Base::curate`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Curated {
    /// New player entity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub player: Option<crate::curation::PlayerId>,
    /// New event entity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event: Option<crate::curation::EventId>,
    /// New link.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub link: Option<crate::curation::LinkId>,
}

/// Target of a correction import.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Target {
    pub(crate) game: GameId,
    pub(crate) corrects: VersionId,
}

/// Header-derived external identifiers of versions:
/// `external_hash(id) ++ version` → `str namespace, str value`.
pub(crate) const HDR_EXTERNAL: &str = "hdr_external";
/// Entities created by curation: `kind ++ id` → present.
const ENTITY: &str = "cur_entity";
/// Namespace policies: `hash(namespace)` → `str namespace, u8 policy`.
const POLICY: &str = "cur_policy";
/// External identifiers by entity: `entity ++ hash(id)` → `str ns, str value`.
const EXT_BY_ENTITY: &str = "cur_ext_entity";
/// External identifiers by value: `hash(id) ++ entity` → present.
const EXT_BY_ID: &str = "cur_ext_id";
/// Documented player names: `entity ++ hash(normalised name)` → JSON of
/// [`Alias`].
const ALIAS: &str = "cur_alias";
/// Documented names by name: `hash(normalised name) ++ entity` → present.
const ALIAS_BY_NAME: &str = "cur_alias_name";
/// Links: `link` → JSON of [`Link`].
const LINKS: &str = "cur_link";
/// Links by entity: `entity ++ link` → present while active.
const LINK_BY_ENTITY: &str = "cur_link_entity";
/// Attributions: `version ++ color ++ order` → player.
const ATTR: &str = "cur_attr";
/// Attributions by player: `player ++ version ++ color ++ order` → present.
const ATTR_BY_PLAYER: &str = "cur_attr_player";
/// Active version of a game: `game` → `varint` version (absent payload:
/// withdrawn). Without entry, the game's first version is active.
const ACTIVE: &str = "cur_active";
/// Activity of a version that differs from the default (active):
/// `version` → `u8` 1 active, 0 inactive.
const VSTATE: &str = "cur_vstate";

const PRESENT: u8 = 0;
const REMOVED: u8 = 1;

/// True for the tables whose latest value wins (compaction, reads).
pub(crate) fn is_state_table(name: &str) -> bool {
    name.starts_with("cur_") && name != "cur_journal"
}

/// Generation that wrote a state value.
pub(crate) fn state_generation(value: &[u8]) -> Result<u64, StoreError> {
    let mut a = [0_u8; 8];
    a.copy_from_slice(
        value
            .get(..8)
            .ok_or_else(|| StoreError::corrupt("state value"))?,
    );
    Ok(u64::from_le_bytes(a))
}

/// 16-byte key of an external identifier.
pub(crate) fn external_hash(id: &ExternalId) -> [u8; 16] {
    let mut h = Sha256::new();
    h.update(id.namespace.as_bytes());
    h.update([0]);
    h.update(id.value.as_bytes());
    let d: [u8; 32] = h.finalize().into();
    let mut out = [0_u8; 16];
    out.copy_from_slice(d.get(..16).unwrap_or(&[0; 16]));
    out
}

fn ns_hash(namespace: &str) -> [u8; 16] {
    external_hash(&ExternalId {
        namespace: namespace.into(),
        value: String::new(),
    })
}

pub(crate) fn entity_key(e: Entity) -> [u8; 9] {
    let (kind, id) = match e {
        Entity::Player(p) => (0, p.0),
        Entity::Event(v) => (1, v.0),
        Entity::Game(g) => (2, g.0),
        Entity::Source(s) => (3, s.0),
    };
    let mut k = [0_u8; 9];
    k[0] = kind;
    k[1..].copy_from_slice(&id.to_be_bytes());
    k
}

fn entity_of(key: &[u8]) -> Result<Entity, StoreError> {
    let kind = *key
        .first()
        .ok_or_else(|| StoreError::corrupt("entity key"))?;
    let id = u64_at(key, 1)?;
    Ok(match kind {
        0 => Entity::Player(PlayerId(id)),
        1 => Entity::Event(EventId(id)),
        2 => Entity::Game(GameId(id)),
        3 => Entity::Source(SourceId(id)),
        _ => return Err(StoreError::corrupt("entity kind")),
    })
}

fn u64_at(key: &[u8], at: usize) -> Result<u64, StoreError> {
    let mut a = [0_u8; 8];
    a.copy_from_slice(
        key.get(at..at + 8)
            .ok_or_else(|| StoreError::corrupt("key too short"))?,
    );
    Ok(u64::from_be_bytes(a))
}

fn mention_key(version: VersionId, color: Color, order: usize) -> Result<Vec<u8>, StoreError> {
    let order = u32::try_from(order).map_err(|_| StoreError::Invalid("mention order".into()))?;
    let mut k = be(version.0).to_vec();
    k.push(match color {
        Color::White => 0,
        Color::Black => 1,
    });
    k.extend_from_slice(&order.to_be_bytes());
    Ok(k)
}

fn mention_of(key: &[u8]) -> Result<(VersionId, Color, usize), StoreError> {
    let version = VersionId(u64_at(key, 0)?);
    let color = match key.get(8) {
        Some(0) => Color::White,
        Some(1) => Color::Black,
        _ => return Err(StoreError::corrupt("mention color")),
    };
    let mut o = [0_u8; 4];
    o.copy_from_slice(
        key.get(9..13)
            .ok_or_else(|| StoreError::corrupt("mention key"))?,
    );
    Ok((version, color, u32::from_be_bytes(o) as usize))
}

fn ext_value(id: &ExternalId) -> Vec<u8> {
    let mut v = Vec::new();
    put_str(&mut v, &id.namespace);
    put_str(&mut v, &id.value);
    v
}

fn ext_of(value: &[u8]) -> Result<ExternalId, StoreError> {
    let mut c = Cursor::new(value);
    Ok(ExternalId {
        namespace: c.str()?,
        value: c.str()?,
    })
}

const fn same_type(a: Entity, b: Entity) -> bool {
    matches!(
        (a, b),
        (Entity::Player(_), Entity::Player(_))
            | (Entity::Event(_), Entity::Event(_))
            | (Entity::Game(_), Entity::Game(_))
            | (Entity::Source(_), Entity::Source(_))
    )
}

const fn is_game_kind(kind: &LinkKind) -> bool {
    matches!(
        kind,
        LinkKind::SameEncounter
            | LinkKind::DuplicateOf
            | LinkKind::CorrectionOf
            | LinkKind::FragmentOf
            | LinkKind::ContinuationOf
            | LinkKind::Replayed
    )
}

/// 16-byte key of a normalised name.
fn name_hash(normalized: &str) -> [u8; 16] {
    ns_hash(&format!("name\0{normalized}"))
}

/// A side of a game whose name matches a searched name (DQ04).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedSide {
    /// Version.
    pub version: VersionId,
    /// Side.
    pub color: Color,
    /// Order of the mention on its side.
    pub order: usize,
    /// Name as written.
    pub raw: String,
    /// Player entity the mention is attributed to, if any.
    pub player: Option<PlayerId>,
}

/// What a name designates (DQ04): the players documenting it, the sides
/// that write it, and whether it is ambiguous. Nothing is decided: an
/// ambiguity is exposed, never resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameReport {
    /// Search normalisation of the name.
    pub normalized: String,
    /// Players with this documented name.
    pub documented: Vec<PlayerId>,
    /// Sides of games whose mention has this normalisation.
    pub sides: Vec<NamedSide>,
    /// Candidate players: documented, or holding an attributed mention.
    pub candidates: Vec<PlayerId>,
    /// Sides with no attribution.
    pub unattributed: usize,
    /// More than one candidate player.
    pub ambiguous: bool,
}

fn json_err(e: &serde_json::Error) -> StoreError {
    StoreError::corrupt(format!("curation record: {e}"))
}

impl Base {
    // ---- state tables ----

    /// Writes a state value in the pending batch, stamped with the
    /// generation that will publish it; `None` removes the key.
    fn state_put(&mut self, table: &'static str, key: &[u8], payload: Option<&[u8]>) {
        let mut v = (self.manifest.generation + 1).to_le_bytes().to_vec();
        match payload {
            Some(p) => {
                v.push(PRESENT);
                v.extend_from_slice(p);
            }
            None => v.push(REMOVED),
        }
        self.batch.bytes += key.len() + v.len() + 32;
        self.batch
            .state
            .entry(table)
            .or_default()
            .insert(key.to_vec(), v);
    }

    /// Latest raw value of a key (pending batch first, then the segment
    /// value of the highest generation).
    fn state_raw(&self, table: &str, key: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
        if let Some(v) = self.batch.state.get(table).and_then(|t| t.get(key)) {
            return Ok(Some(v.clone()));
        }
        let mut best: Option<(u64, Vec<u8>)> = None;
        for seg in &self.segments {
            if let Some(v) = seg.get(table, key)? {
                let g = state_generation(&v)?;
                if best.as_ref().is_none_or(|(b, _)| g > *b) {
                    best = Some((g, v));
                }
            }
        }
        Ok(best.map(|(_, v)| v))
    }

    fn payload(raw: Vec<u8>) -> Result<Option<Vec<u8>>, StoreError> {
        match raw.get(8) {
            Some(&PRESENT) => Ok(Some(raw.get(9..).unwrap_or_default().to_vec())),
            Some(&REMOVED) => Ok(None),
            _ => Err(StoreError::corrupt("state flag")),
        }
    }

    /// Current payload of a key, `None` if absent or removed.
    fn state_get(&self, table: &str, key: &[u8]) -> Result<Option<Vec<u8>>, StoreError> {
        match self.state_raw(table, key)? {
            Some(raw) => Self::payload(raw),
            None => Ok(None),
        }
    }

    /// Current entries whose key starts with `prefix`.
    fn state_prefix(
        &self,
        table: &str,
        prefix: &[u8],
    ) -> Result<BTreeMap<Vec<u8>, Vec<u8>>, StoreError> {
        let mut latest: BTreeMap<Vec<u8>, (u64, Vec<u8>)> = BTreeMap::new();
        let mut consider = |k: Vec<u8>, v: Vec<u8>| -> Result<(), StoreError> {
            let g = state_generation(&v)?;
            if latest.get(&k).is_none_or(|(b, _)| g > *b) {
                latest.insert(k, (g, v));
            }
            Ok(())
        };
        for seg in &self.segments {
            for (k, v) in seg.prefix(table, prefix)? {
                consider(k, v)?;
            }
        }
        if let Some(t) = self.batch.state.get(table) {
            for (k, v) in t.range(prefix.to_vec()..) {
                if !k.starts_with(prefix) {
                    break;
                }
                consider(k.clone(), v.clone())?;
            }
        }
        let mut out = BTreeMap::new();
        for (k, (_, raw)) in latest {
            if let Some(p) = Self::payload(raw)? {
                out.insert(k, p);
            }
        }
        Ok(out)
    }

    /// Every version that curation has made inactive.
    pub(crate) fn inactive_versions(&self) -> Result<BTreeSet<u64>, StoreError> {
        let mut latest: BTreeMap<u64, (u64, Vec<u8>)> = BTreeMap::new();
        for seg in &self.segments {
            seg.scan(VSTATE, |k, v| {
                let id = u64_at(k, 0)?;
                let g = state_generation(v)?;
                if latest.get(&id).is_none_or(|(b, _)| g > *b) {
                    latest.insert(id, (g, v.to_vec()));
                }
                Ok(())
            })?;
        }
        let mut out = BTreeSet::new();
        for (id, (_, raw)) in latest {
            if Self::payload(raw)?.as_deref() == Some(&[0]) {
                out.insert(id);
            }
        }
        Ok(out)
    }

    /// Versions among `versions` that curation has made inactive.
    pub(crate) fn inactive_among(
        &self,
        versions: impl Iterator<Item = VersionId>,
    ) -> Result<HashSet<VersionId>, StoreError> {
        let has_state = self
            .segments
            .iter()
            .any(|s| s.table(VSTATE).is_some_and(|t| !t.is_empty()));
        if !has_state {
            return Ok(HashSet::new());
        }
        let mut ids: Vec<u64> = versions.map(|v| v.0).collect();
        ids.sort_unstable();
        ids.dedup();
        let mut latest: BTreeMap<u64, (u64, Vec<u8>)> = BTreeMap::new();
        for seg in &self.segments {
            for (k, v) in seg.join_ids(VSTATE, &ids)? {
                let id = u64_at(&k, 0)?;
                let g = state_generation(&v)?;
                if latest.get(&id).is_none_or(|(b, _)| g > *b) {
                    latest.insert(id, (g, v));
                }
            }
        }
        let mut out = HashSet::new();
        for (id, (_, raw)) in latest {
            if Self::payload(raw)?.as_deref() == Some(&[0]) {
                out.insert(VersionId(id));
            }
        }
        Ok(out)
    }

    // ---- operations ----

    /// Checks that the operation was prepared on the current generation
    /// and that nothing else is pending.
    fn begin(&self, expected: u64) -> Result<(), StoreError> {
        self.writer()?;
        if !self.batch.is_empty() {
            return Err(StoreError::Invalid(
                "publish the pending batch before a curation operation".into(),
            ));
        }
        if expected != self.manifest.generation {
            return Err(StoreError::Stale {
                expected,
                current: self.manifest.generation,
            });
        }
        Ok(())
    }

    /// Journals the operation and publishes it as one generation.
    fn commit(&mut self, op: CurationOp, actor: &Actor) -> Result<(), StoreError> {
        let mut entry = JournalEntry {
            seq: self.manifest.curation_seq,
            generation: self.manifest.generation + 1,
            op,
            author: actor.author.clone(),
            reason: actor.reason.clone(),
            prev_hash: self.manifest.curation_hash.clone(),
            hash: String::new(),
        };
        entry.hash = entry_hash(&entry).map_err(|e| StoreError::Invalid(e.to_string()))?;
        self.batch.curation.push(entry);
        if let Err(e) = self.flush() {
            // Nothing published: the operation did not happen.
            self.batch = super::Batch::default();
            return Err(e);
        }
        // The operation is durable; merging the head segments is
        // housekeeping, and its failure leaves the base valid (T04): it
        // is retried at the next operation; its error is kept for the
        // caller ([`Base::housekeeping_error`]).
        self.housekeep();
        Ok(())
    }

    fn exists(&self, entity: Entity) -> Result<bool, StoreError> {
        Ok(match entity {
            Entity::Player(_) | Entity::Event(_) => {
                self.state_get(ENTITY, &entity_key(entity))?.is_some()
            }
            Entity::Game(g) => !self.versions_of_game(g)?.is_empty(),
            Entity::Source(s) => self.source(s).is_some(),
        })
    }

    fn require(&self, entity: Entity) -> Result<(), StoreError> {
        if self.exists(entity)? {
            Ok(())
        } else {
            Err(StoreError::Invalid(format!("unknown entity {entity:?}")))
        }
    }

    /// Creates a player entity (CUR02).
    ///
    /// # Errors
    /// Stale generation, read-only base, I/O.
    pub fn create_player(&mut self, expected: u64, actor: &Actor) -> Result<PlayerId, StoreError> {
        self.begin(expected)?;
        let player = PlayerId(self.next(PLAYER, "player")?);
        self.state_put(ENTITY, &entity_key(Entity::Player(player)), Some(&[]));
        self.commit(CurationOp::CreatePlayer { player }, actor)?;
        Ok(player)
    }

    /// Attaches a documented name to a player entity (DQ04). Returns the
    /// other players holding the same name (homonyms, never refused).
    ///
    /// # Errors
    /// Stale generation, unknown player, empty name, name already attached
    /// to this player, second primary name, I/O.
    pub fn add_alias(
        &mut self,
        expected: u64,
        player: PlayerId,
        alias: Alias,
        actor: &Actor,
    ) -> Result<Vec<PlayerId>, StoreError> {
        self.begin(expected)?;
        let entity = Entity::Player(player);
        self.require(entity)?;
        let key = normalize_name(&alias.name);
        if key.is_empty() {
            return Err(StoreError::Invalid("empty name".into()));
        }
        let h = name_hash(&key);
        let ek = entity_key(entity);
        let current = self.aliases(player)?;
        if current.iter().any(|a| normalize_name(&a.name) == key) {
            return Err(StoreError::Invalid("name already attached".into()));
        }
        if alias.kind == AliasKind::Primary && current.iter().any(|a| a.kind == AliasKind::Primary)
        {
            return Err(StoreError::Invalid("the player has a primary name".into()));
        }
        let homonyms: Vec<PlayerId> = self
            .players_named(&alias.name)?
            .into_iter()
            .filter(|p| *p != player)
            .collect();
        let json = serde_json::to_vec(&alias).map_err(|e| json_err(&e))?;
        self.state_put(ALIAS, &[&ek[..], &h[..]].concat(), Some(&json));
        self.state_put(ALIAS_BY_NAME, &[&h[..], &ek[..]].concat(), Some(&[]));
        self.commit(CurationOp::AddAlias { player, alias }, actor)?;
        Ok(homonyms)
    }

    /// Detaches a documented name.
    ///
    /// # Errors
    /// Stale generation, name not attached, I/O.
    pub fn remove_alias(
        &mut self,
        expected: u64,
        player: PlayerId,
        name: &str,
        actor: &Actor,
    ) -> Result<(), StoreError> {
        self.begin(expected)?;
        let h = name_hash(&normalize_name(name));
        let ek = entity_key(Entity::Player(player));
        let key = [&ek[..], &h[..]].concat();
        if self.state_get(ALIAS, &key)?.is_none() {
            return Err(StoreError::Invalid("name not attached".into()));
        }
        self.state_put(ALIAS, &key, None);
        self.state_put(ALIAS_BY_NAME, &[&h[..], &ek[..]].concat(), None);
        self.commit(
            CurationOp::RemoveAlias {
                player,
                name: name.to_string(),
            },
            actor,
        )
    }

    /// Documented names of a player.
    ///
    /// # Errors
    /// Corruption.
    pub fn aliases(&self, player: PlayerId) -> Result<Vec<Alias>, StoreError> {
        let ek = entity_key(Entity::Player(player));
        let mut out = Vec::new();
        for v in self.state_prefix(ALIAS, &ek)?.values() {
            out.push(serde_json::from_slice(v).map_err(|e| json_err(&e))?);
        }
        Ok(out)
    }

    /// Players with a documented name equal to `name` after search
    /// normalisation.
    ///
    /// # Errors
    /// Corruption.
    pub fn players_named(&self, name: &str) -> Result<Vec<PlayerId>, StoreError> {
        let h = name_hash(&normalize_name(name));
        let mut out = Vec::new();
        for k in self.state_prefix(ALIAS_BY_NAME, &h)?.keys() {
            if let Entity::Player(p) = entity_of(k.get(16..).unwrap_or_default())? {
                out.push(p);
            }
        }
        Ok(out)
    }

    /// What a name designates (DQ04): documented players, the sides that
    /// write it (scan of the versions; an index comes with S3) and the
    /// attribution of each, and whether the name is ambiguous.
    ///
    /// # Errors
    /// Corruption, I/O.
    pub fn name_report(&self, name: &str) -> Result<NameReport, StoreError> {
        let normalized = normalize_name(name);
        let documented = self.players_named(name)?;
        let mut sides = Vec::new();
        for id in self.version_ids()? {
            let Some(v) = self.version(id)? else { continue };
            let meta = self.version_meta(&v)?;
            for (color, side) in [(Color::White, &meta.white), (Color::Black, &meta.black)] {
                for m in &side.mentions {
                    if m.normalized == normalized {
                        sides.push(NamedSide {
                            version: id,
                            color,
                            order: m.order,
                            raw: m.raw.clone(),
                            player: self.attribution(id, color, m.order)?,
                        });
                    }
                }
            }
        }
        let mut candidates: BTreeSet<PlayerId> = documented.iter().copied().collect();
        candidates.extend(sides.iter().filter_map(|s| s.player));
        let unattributed = sides.iter().filter(|s| s.player.is_none()).count();
        Ok(NameReport {
            normalized,
            documented,
            sides,
            ambiguous: candidates.len() > 1,
            candidates: candidates.into_iter().collect(),
            unattributed,
        })
    }

    /// Reference name of a player under `scope`: its primary name, else
    /// the primary name of the lowest player linked to it.
    fn entity_name(
        &self,
        player: PlayerId,
        scope: &LinkScope,
    ) -> Result<Option<String>, StoreError> {
        for e in self.component(Entity::Player(player), scope)? {
            if let Entity::Player(p) = e
                && let Some(a) = self
                    .aliases(p)?
                    .into_iter()
                    .find(|a| a.kind == AliasKind::Primary)
            {
                return Ok(Some(a.name));
            }
        }
        Ok(None)
    }

    /// Curated view of a game (CH07, CUR02, CUR03): its **active**
    /// version, regenerated (with comments, NAGs and variations if
    /// `annotated`); each mention attributed to a player is written with
    /// the reference name of that player (its primary name, or that of a
    /// player linked to it under `scope`); the tags `GpvGame`, `GpvVersion`,
    /// `GpvWhitePlayers`, `GpvBlackPlayers` and `GpvLinkedGames` (games
    /// reached through the active links of `scope`) are added. `None` for a
    /// withdrawn game. The source bytes are never changed.
    ///
    /// # Errors
    /// Unknown game, unreadable record, corruption, I/O.
    pub fn export_curated(
        &self,
        game: GameId,
        annotated: bool,
        scope: &LinkScope,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        use crate::pgn::export::{export_annotated, export_game};
        use crate::pgn::game::{IllegalMovePolicy, Tag, parse_record};
        if self.versions_of_game(game)?.is_empty() {
            return Err(StoreError::Invalid(format!("unknown game {}", game.0)));
        }
        let Some(id) = self.active_version(game)? else {
            return Ok(None);
        };
        let v = self
            .version(id)?
            .ok_or_else(|| StoreError::corrupt("active version"))?;
        let bytes = self.version_bytes(&v)?;
        let mut options = ImportPolicy::default().parse;
        if v.partial {
            options.illegal = IllegalMovePolicy::KeepPrefix;
        }
        let mut parsed = parse_record(&bytes, &options)
            .map_err(|e| StoreError::Invalid(format!("version {}: {e}", id.0)))?;
        let meta = self.version_meta(&v)?;
        let mut extra: Vec<(&str, String)> = vec![
            ("GpvGame", game.0.to_string()),
            ("GpvVersion", id.0.to_string()),
        ];
        for (color, side, tag, ids_tag) in [
            (Color::White, &meta.white, "White", "GpvWhitePlayers"),
            (Color::Black, &meta.black, "Black", "GpvBlackPlayers"),
        ] {
            let mut names = Vec::new();
            let mut ids = Vec::new();
            for m in &side.mentions {
                let player = self.attribution(id, color, m.order)?;
                let name = match player {
                    Some(p) => self.entity_name(p, scope)?,
                    None => None,
                };
                names.push(name.unwrap_or_else(|| m.raw.clone()));
                ids.push(player.map_or_else(|| "?".to_string(), |p| p.0.to_string()));
            }
            if !names.is_empty() {
                let value = names.join(":").into_bytes();
                match parsed.tags.iter_mut().find(|t| t.name == tag) {
                    Some(t) => t.value = value,
                    None => parsed.tags.push(Tag {
                        name: tag.into(),
                        value,
                        offset: 0,
                    }),
                }
                if ids.iter().any(|i| i != "?") {
                    extra.push((ids_tag, ids.join(":")));
                }
            }
        }
        let linked: Vec<String> = self
            .linked_games(game, scope)?
            .into_iter()
            .filter(|g| *g != game)
            .map(|g| g.0.to_string())
            .collect();
        if !linked.is_empty() {
            extra.push(("GpvLinkedGames", linked.join(" ")));
        }
        parsed.tags.retain(|t| !t.name.starts_with("Gpv"));
        for (name, value) in extra {
            parsed.tags.push(Tag {
                name: name.into(),
                value: value.into_bytes(),
                offset: 0,
            });
        }
        Ok(Some(if annotated {
            export_annotated(&bytes, &parsed)
        } else {
            export_game(&parsed)
        }))
    }

    /// Creates an event entity.
    ///
    /// # Errors
    /// Stale generation, read-only base, I/O.
    pub fn create_event(&mut self, expected: u64, actor: &Actor) -> Result<EventId, StoreError> {
        self.begin(expected)?;
        let event = EventId(self.next(EVENT, "event")?);
        self.state_put(ENTITY, &entity_key(Entity::Event(event)), Some(&[]));
        self.commit(CurationOp::CreateEvent { event }, actor)?;
        Ok(event)
    }

    /// Sets the uniqueness policy of a namespace (CUR01).
    ///
    /// # Errors
    /// Stale generation, read-only base, I/O.
    pub fn set_namespace_policy(
        &mut self,
        expected: u64,
        namespace: &str,
        policy: Uniqueness,
        actor: &Actor,
    ) -> Result<(), StoreError> {
        self.begin(expected)?;
        let mut v = Vec::new();
        put_str(&mut v, namespace);
        v.push(u8::from(policy == Uniqueness::Refuse));
        self.state_put(POLICY, &ns_hash(namespace), Some(&v));
        self.commit(
            CurationOp::SetNamespacePolicy {
                namespace: namespace.to_string(),
                policy,
            },
            actor,
        )
    }

    fn policy(&self, namespace: &str) -> Result<Uniqueness, StoreError> {
        Ok(match self.state_get(POLICY, &ns_hash(namespace))? {
            Some(v) if v.last() == Some(&1) => Uniqueness::Refuse,
            _ => Uniqueness::Signal,
        })
    }

    /// Attaches an external identifier (CUR01). Returns the other entities
    /// of the same kind holding it; under [`Uniqueness::Refuse`] a conflict
    /// is an error.
    ///
    /// # Errors
    /// Stale generation, unknown entity, refused conflict, I/O.
    pub fn add_external_id(
        &mut self,
        expected: u64,
        entity: Entity,
        id: ExternalId,
        actor: &Actor,
    ) -> Result<Vec<Entity>, StoreError> {
        self.begin(expected)?;
        self.require(entity)?;
        if id.namespace.is_empty() || id.value.is_empty() {
            return Err(StoreError::Invalid("empty namespace or value".into()));
        }
        let h = external_hash(&id);
        let mut conflicts = Vec::new();
        for k in self.state_prefix(EXT_BY_ID, &h)?.keys() {
            let other = entity_of(k.get(16..).unwrap_or_default())?;
            if other != entity && same_type(other, entity) {
                conflicts.push(other);
            }
        }
        if self.policy(&id.namespace)? == Uniqueness::Refuse && !conflicts.is_empty() {
            return Err(StoreError::Conflict(format!(
                "{}:{} already held by {:?}",
                id.namespace, id.value, conflicts
            )));
        }
        let ek = entity_key(entity);
        let by_entity = [&ek[..], &h[..]].concat();
        if self.state_get(EXT_BY_ENTITY, &by_entity)?.is_some() {
            return Err(StoreError::Invalid("identifier already attached".into()));
        }
        self.state_put(EXT_BY_ENTITY, &by_entity, Some(&ext_value(&id)));
        self.state_put(EXT_BY_ID, &[&h[..], &ek[..]].concat(), Some(&[]));
        self.commit(CurationOp::AddExternalId { entity, id }, actor)?;
        Ok(conflicts)
    }

    /// Detaches an external identifier.
    ///
    /// # Errors
    /// Stale generation, identifier not attached, I/O.
    pub fn remove_external_id(
        &mut self,
        expected: u64,
        entity: Entity,
        id: &ExternalId,
        actor: &Actor,
    ) -> Result<(), StoreError> {
        self.begin(expected)?;
        let h = external_hash(id);
        let ek = entity_key(entity);
        let by_entity = [&ek[..], &h[..]].concat();
        if self.state_get(EXT_BY_ENTITY, &by_entity)?.is_none() {
            return Err(StoreError::Invalid("identifier not attached".into()));
        }
        self.state_put(EXT_BY_ENTITY, &by_entity, None);
        self.state_put(EXT_BY_ID, &[&h[..], &ek[..]].concat(), None);
        self.commit(
            CurationOp::RemoveExternalId {
                entity,
                id: id.clone(),
            },
            actor,
        )
    }

    /// Creates a typed link (CUR02). Nothing is merged.
    ///
    /// # Errors
    /// Stale generation, unknown entity, kind not valid, I/O.
    #[allow(clippy::too_many_arguments)]
    pub fn add_link(
        &mut self,
        expected: u64,
        kind: LinkKind,
        a: Entity,
        b: Entity,
        confidence: Option<u8>,
        source: &str,
        actor: &Actor,
    ) -> Result<LinkId, StoreError> {
        self.begin(expected)?;
        self.require(a)?;
        self.require(b)?;
        if a == b {
            return Err(StoreError::Invalid("link to itself".into()));
        }
        let valid = match &kind {
            k if is_game_kind(k) => matches!((a, b), (Entity::Game(_), Entity::Game(_))),
            LinkKind::SameEntity => matches!(
                (a, b),
                (Entity::Player(_), Entity::Player(_)) | (Entity::Event(_), Entity::Event(_))
            ),
            LinkKind::Custom(name) => name.contains(':') && same_type(a, b),
            _ => false,
        };
        if !valid {
            return Err(StoreError::Invalid(format!(
                "{kind:?} cannot link {a:?} and {b:?}"
            )));
        }
        if confidence.is_some_and(|c| c > 100) {
            return Err(StoreError::Invalid("confidence above 100".into()));
        }
        let link = LinkId(self.next(LINK, "link")?);
        let record = Link {
            id: link,
            kind: kind.clone(),
            a,
            b,
            confidence,
            source: source.to_string(),
            created: self.manifest.generation + 1,
            removed: None,
        };
        let json = serde_json::to_vec(&record).map_err(|e| json_err(&e))?;
        self.state_put(LINKS, &be(link.0), Some(&json));
        for e in [a, b] {
            self.state_put(
                LINK_BY_ENTITY,
                &[&entity_key(e)[..], &be(link.0)[..]].concat(),
                Some(&[]),
            );
        }
        self.commit(
            CurationOp::AddLink {
                link,
                kind,
                a,
                b,
                confidence,
                source: source.to_string(),
            },
            actor,
        )?;
        Ok(link)
    }

    /// Removes a link; it stays readable with its removal generation.
    ///
    /// # Errors
    /// Stale generation, unknown or removed link, I/O.
    pub fn remove_link(
        &mut self,
        expected: u64,
        link: LinkId,
        actor: &Actor,
    ) -> Result<(), StoreError> {
        self.begin(expected)?;
        let mut record = match self.link(link)? {
            Some(l) if l.removed.is_none() => l,
            _ => return Err(StoreError::Invalid("no such active link".into())),
        };
        record.removed = Some(self.manifest.generation + 1);
        let json = serde_json::to_vec(&record).map_err(|e| json_err(&e))?;
        self.state_put(LINKS, &be(link.0), Some(&json));
        for e in [record.a, record.b] {
            self.state_put(
                LINK_BY_ENTITY,
                &[&entity_key(e)[..], &be(link.0)[..]].concat(),
                None,
            );
        }
        self.commit(CurationOp::RemoveLink { link }, actor)
    }

    fn mention_exists(
        &self,
        version: VersionId,
        color: Color,
        order: usize,
    ) -> Result<bool, StoreError> {
        let Some(v) = self.version(version)? else {
            return Ok(false);
        };
        let meta = self.version_meta(&v)?;
        let side = match color {
            Color::White => &meta.white,
            Color::Black => &meta.black,
        };
        Ok(order < side.mentions.len())
    }

    /// Attributes a mention to a player entity (separating homonyms).
    ///
    /// # Errors
    /// Stale generation, unknown mention or player, I/O.
    pub fn attribute_mention(
        &mut self,
        expected: u64,
        version: VersionId,
        color: Color,
        order: usize,
        player: PlayerId,
        actor: &Actor,
    ) -> Result<(), StoreError> {
        self.begin(expected)?;
        self.require(Entity::Player(player))?;
        if !self.mention_exists(version, color, order)? {
            return Err(StoreError::Invalid("unknown mention".into()));
        }
        let mk = mention_key(version, color, order)?;
        if let Some(previous) = self.state_get(ATTR, &mk)? {
            let old = u64_at(&previous, 0)?;
            self.state_put(ATTR_BY_PLAYER, &[&be(old)[..], &mk[..]].concat(), None);
        }
        self.state_put(ATTR, &mk, Some(&be(player.0)));
        self.state_put(
            ATTR_BY_PLAYER,
            &[&be(player.0)[..], &mk[..]].concat(),
            Some(&[]),
        );
        self.commit(
            CurationOp::AttributeMention {
                version,
                color,
                order,
                player,
            },
            actor,
        )
    }

    /// Detaches a mention from its player entity.
    ///
    /// # Errors
    /// Stale generation, mention not attributed, I/O.
    pub fn detach_mention(
        &mut self,
        expected: u64,
        version: VersionId,
        color: Color,
        order: usize,
        actor: &Actor,
    ) -> Result<(), StoreError> {
        self.begin(expected)?;
        let mk = mention_key(version, color, order)?;
        let Some(previous) = self.state_get(ATTR, &mk)? else {
            return Err(StoreError::Invalid("mention not attributed".into()));
        };
        let old = u64_at(&previous, 0)?;
        self.state_put(ATTR, &mk, None);
        self.state_put(ATTR_BY_PLAYER, &[&be(old)[..], &mk[..]].concat(), None);
        self.commit(
            CurationOp::DetachMention {
                version,
                color,
                order,
            },
            actor,
        )
    }

    /// Active version of a game: the one curation activated, the game's
    /// first version otherwise; `None` if the game is withdrawn or unknown.
    ///
    /// # Errors
    /// Corruption.
    pub fn active_version(&self, game: GameId) -> Result<Option<VersionId>, StoreError> {
        match self.state_raw(ACTIVE, &be(game.0))? {
            Some(raw) => match Self::payload(raw)? {
                Some(p) => Ok(Some(VersionId(Cursor::new(&p).varint()?))),
                None => Ok(None),
            },
            None => Ok(self.versions_of_game(game)?.first().copied()),
        }
    }

    /// Makes `version` the active version of `game` (`None`: withdrawn).
    fn set_active(&mut self, game: GameId, version: Option<VersionId>) -> Result<(), StoreError> {
        if let Some(old) = self.active_version(game)? {
            self.state_put(VSTATE, &be(old.0), Some(&[0]));
        }
        match version {
            Some(v) => {
                self.state_put(VSTATE, &be(v.0), Some(&[1]));
                let mut p = Vec::new();
                put_varint(&mut p, v.0);
                self.state_put(ACTIVE, &be(game.0), Some(&p));
            }
            None => self.state_put(ACTIVE, &be(game.0), None),
        }
        Ok(())
    }

    /// Activates a version of a game (CUR03).
    ///
    /// # Errors
    /// Stale generation, version not of this game, already active, I/O.
    pub fn activate_version(
        &mut self,
        expected: u64,
        game: GameId,
        version: VersionId,
        actor: &Actor,
    ) -> Result<(), StoreError> {
        self.begin(expected)?;
        if self.version(version)?.is_none_or(|v| v.game != game) {
            return Err(StoreError::Invalid(
                "version does not belong to game".into(),
            ));
        }
        if self.active_version(game)? == Some(version) {
            return Err(StoreError::Invalid("version already active".into()));
        }
        self.set_active(game, Some(version))?;
        self.commit(CurationOp::ActivateVersion { game, version }, actor)
    }

    /// Withdraws a game: no version active; reversible by activation.
    ///
    /// # Errors
    /// Stale generation, game without active version, I/O.
    pub fn retire_game(
        &mut self,
        expected: u64,
        game: GameId,
        actor: &Actor,
    ) -> Result<(), StoreError> {
        self.begin(expected)?;
        if self.active_version(game)?.is_none() {
            return Err(StoreError::Invalid("game has no active version".into()));
        }
        self.set_active(game, None)?;
        self.commit(CurationOp::RetireGame { game }, actor)
    }

    /// Imports a correction of `corrects` as a new version of `game`, with
    /// its own source (CUR04); the original stays available. Exactly one
    /// valid game is expected.
    ///
    /// # Errors
    /// Stale generation, wrong version, input not one valid game, I/O.
    #[allow(clippy::too_many_arguments)]
    pub fn import_correction<R: Read>(
        &mut self,
        expected: u64,
        game: GameId,
        corrects: VersionId,
        mut input: R,
        meta: SourceMeta,
        policy: &ImportPolicy,
        activate: bool,
        actor: &Actor,
    ) -> Result<VersionId, StoreError> {
        self.begin(expected)?;
        if self.version(corrects)?.is_none_or(|v| v.game != game) {
            return Err(StoreError::Invalid(
                "corrected version does not belong to game".into(),
            ));
        }
        let origin = meta.origin.clone();
        let strict = StorePolicy {
            import: ImportPolicy {
                strict: true,
                ..*policy
            },
            batch_bytes: usize::MAX,
        };
        self.check_space(0)?;
        let (sha256, length) = self.store_source(&mut input, policy.max_source_bytes)?;
        self.batch.last_version = None;
        let outcome = self.import_stored(
            sha256,
            length,
            meta,
            &strict,
            Some(Target { game, corrects }),
        );
        let report_ok = self
            .batch
            .reports
            .last()
            .is_some_and(|r| r.published == 1 && r.rejected == 0 && !r.aborted);
        let version = match (outcome, self.batch.last_version, report_ok) {
            (Ok(()), Some(v), true) => v,
            (Err(e), _, _) => {
                self.batch = super::Batch::default();
                return Err(e);
            }
            _ => {
                self.batch = super::Batch::default();
                return Err(StoreError::Invalid(
                    "a correction must be exactly one valid game".into(),
                ));
            }
        };
        if activate {
            self.set_active(game, Some(version))?;
        } else {
            self.state_put(VSTATE, &be(version.0), Some(&[0]));
        }
        self.commit(
            CurationOp::Correction {
                game,
                corrects,
                version,
                source_sha256: super::hex(&sha256),
                origin,
                activate,
            },
            actor,
        )?;
        Ok(version)
    }

    // ---- queries ----

    /// Player entities.
    ///
    /// # Errors
    /// Corruption.
    pub fn players(&self) -> Result<Vec<PlayerId>, StoreError> {
        self.state_prefix(ENTITY, &[0])?
            .keys()
            .map(|k| Ok(PlayerId(u64_at(k, 1)?)))
            .collect()
    }

    /// External identifiers attached to an entity by curation.
    ///
    /// # Errors
    /// Corruption.
    pub fn external_ids(&self, entity: Entity) -> Result<Vec<ExternalId>, StoreError> {
        let mut out: Vec<ExternalId> = self
            .state_prefix(EXT_BY_ENTITY, &entity_key(entity))?
            .values()
            .map(|v| ext_of(v))
            .collect::<Result<_, _>>()?;
        out.sort();
        Ok(out)
    }

    /// Entities holding an external identifier: attached by curation, or,
    /// for games, in the headers of their active version (CUR01).
    ///
    /// # Errors
    /// Corruption.
    pub fn find_external(&self, id: &ExternalId) -> Result<Vec<Entity>, StoreError> {
        let h = external_hash(id);
        let mut found = BTreeSet::new();
        for k in self.state_prefix(EXT_BY_ID, &h)?.keys() {
            found.insert(entity_of(k.get(16..).unwrap_or_default())?);
        }
        for seg in &self.segments {
            for (k, v) in seg.prefix(HDR_EXTERNAL, &h)? {
                if ext_of(&v)? != *id {
                    continue;
                }
                let version = VersionId(u64_at(&k, 16)?);
                if let Some(ver) = self.version(version)?
                    && self.active_version(ver.game)? == Some(version)
                {
                    found.insert(Entity::Game(ver.game));
                }
            }
        }
        Ok(found.into_iter().collect())
    }

    /// A link, active or removed.
    ///
    /// # Errors
    /// Corruption.
    pub fn link(&self, id: LinkId) -> Result<Option<Link>, StoreError> {
        self.state_get(LINKS, &be(id.0))?
            .map(|j| serde_json::from_slice(&j).map_err(|e| json_err(&e)))
            .transpose()
    }

    /// Active links touching an entity, by identifier.
    ///
    /// # Errors
    /// Corruption.
    pub fn links_of(&self, entity: Entity) -> Result<Vec<Link>, StoreError> {
        let mut out = Vec::new();
        for k in self
            .state_prefix(LINK_BY_ENTITY, &entity_key(entity))?
            .keys()
        {
            if let Some(l) = self.link(LinkId(u64_at(k, 9)?))?
                && l.removed.is_none()
            {
                out.push(l);
            }
        }
        Ok(out)
    }

    pub(crate) fn component(
        &self,
        start: Entity,
        scope: &LinkScope,
    ) -> Result<BTreeSet<Entity>, StoreError> {
        let mut seen = BTreeSet::from([start]);
        let LinkScope::Kinds(kinds) = scope else {
            return Ok(seen);
        };
        let mut queue = VecDeque::from([start]);
        while let Some(e) = queue.pop_front() {
            for l in self.links_of(e)? {
                if !kinds.contains(&l.kind) {
                    continue;
                }
                let other = if l.a == e { l.b } else { l.a };
                if seen.insert(other) {
                    queue.push_back(other);
                }
            }
        }
        Ok(seen)
    }

    /// Games reachable from `game` through the active links of `scope`.
    ///
    /// # Errors
    /// Corruption.
    pub fn linked_games(
        &self,
        game: GameId,
        scope: &LinkScope,
    ) -> Result<BTreeSet<GameId>, StoreError> {
        Ok(self
            .component(Entity::Game(game), scope)?
            .into_iter()
            .filter_map(|e| {
                if let Entity::Game(g) = e {
                    Some(g)
                } else {
                    None
                }
            })
            .collect())
    }

    /// Versions with a mention attributed to `player` or, with
    /// `SameEntity` in scope, to a player linked to it.
    ///
    /// # Errors
    /// Corruption.
    pub fn player_versions(
        &self,
        player: PlayerId,
        scope: &LinkScope,
    ) -> Result<BTreeSet<VersionId>, StoreError> {
        let mut out = BTreeSet::new();
        for e in self.component(Entity::Player(player), scope)? {
            if let Entity::Player(p) = e {
                for k in self.state_prefix(ATTR_BY_PLAYER, &be(p.0))?.keys() {
                    out.insert(mention_of(k.get(8..).unwrap_or_default())?.0);
                }
            }
        }
        Ok(out)
    }

    /// Player entity of a mention, if attributed.
    ///
    /// # Errors
    /// Corruption.
    pub fn attribution(
        &self,
        version: VersionId,
        color: Color,
        order: usize,
    ) -> Result<Option<PlayerId>, StoreError> {
        self.state_get(ATTR, &mention_key(version, color, order)?)?
            .map(|p| u64_at(&p, 0).map(PlayerId))
            .transpose()
    }

    /// Versions with at least one attributed mention on `color` (both
    /// colours when `None`). Everywhere else, a curated-player predicate on
    /// that side is unknown: its names are missing or not attributed (the
    /// certificate's count, K14).
    ///
    /// # Errors
    /// Corruption.
    pub fn attributed_versions(
        &self,
        color: Option<Color>,
    ) -> Result<BTreeSet<VersionId>, StoreError> {
        let mut out = BTreeSet::new();
        for k in self.state_prefix(ATTR, &[])?.keys() {
            let (v, c, _) = mention_of(k)?;
            if color.is_none_or(|want| want == c) {
                out.insert(v);
            }
        }
        Ok(out)
    }

    /// Curation journal, in order (CUR05).
    ///
    /// # Errors
    /// Corruption, broken hash chain.
    pub fn curation_journal(&self) -> Result<Vec<JournalEntry>, StoreError> {
        let mut out = Vec::new();
        for seg in &self.segments {
            seg.scan("cur_journal", |_, v| {
                out.push(serde_json::from_slice::<JournalEntry>(v).map_err(|e| json_err(&e))?);
                Ok(())
            })?;
        }
        out.sort_by_key(|e| e.seq);
        if out.len() as u64 != self.manifest.curation_seq
            || !Catalog::verify_journal(&out)
            || out.last().map_or("", |e| e.hash.as_str()) != self.manifest.curation_hash
        {
            return Err(StoreError::corrupt("curation journal chain"));
        }
        Ok(out)
    }

    /// Replays a curation journal on this base (a restoration from the
    /// imported sources, CUR05): each operation must yield the recorded
    /// identifiers; correction sources are fetched by SHA-256.
    ///
    /// # Errors
    /// Broken chain, divergent identifiers, invalid operation, I/O.
    pub fn replay_curation(
        &mut self,
        entries: &[JournalEntry],
        source: impl Fn(&str) -> Option<Vec<u8>>,
        policy: &ImportPolicy,
    ) -> Result<(), StoreError> {
        if !Catalog::verify_journal(entries) {
            return Err(StoreError::corrupt("journal hash chain broken"));
        }
        let diverge = |what: &str| StoreError::Invalid(format!("replay diverges: {what}"));
        for e in entries {
            let actor = Actor {
                author: e.author.clone(),
                reason: e.reason.clone(),
            };
            let g = self.manifest.generation;
            match &e.op {
                CurationOp::Correction {
                    game,
                    corrects,
                    version,
                    source_sha256,
                    origin,
                    activate,
                } => {
                    let bytes = source(source_sha256)
                        .ok_or_else(|| diverge("correction source missing"))?;
                    let meta = SourceMeta {
                        origin: origin.clone(),
                        ..SourceMeta::default()
                    };
                    let v = self.import_correction(
                        g,
                        *game,
                        *corrects,
                        &bytes[..],
                        meta,
                        policy,
                        *activate,
                        &actor,
                    )?;
                    if v != *version {
                        return Err(diverge("correction version"));
                    }
                }
                op => {
                    let done = self.curate(g, op, &actor)?;
                    match op {
                        CurationOp::CreatePlayer { player } if done.player != Some(*player) => {
                            return Err(diverge("player id"));
                        }
                        CurationOp::CreateEvent { event } if done.event != Some(*event) => {
                            return Err(diverge("event id"));
                        }
                        CurationOp::AddLink { link, .. } if done.link != Some(*link) => {
                            return Err(diverge("link id"));
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }

    /// Applies one curation operation at generation `expected` (S3.8:
    /// the C ABI and the bindings). The identifiers a creating operation
    /// carries are ignored: the new ones are returned. A correction
    /// carries a source: it goes through [`Self::import_correction`].
    ///
    /// # Errors
    /// Stale generation, invalid operation, correction, I/O.
    pub fn curate(
        &mut self,
        expected: u64,
        op: &CurationOp,
        actor: &Actor,
    ) -> Result<Curated, StoreError> {
        let g = expected;
        let mut done = Curated::default();
        match op {
            CurationOp::CreatePlayer { .. } => {
                done.player = Some(self.create_player(g, actor)?);
            }
            CurationOp::CreateEvent { .. } => {
                done.event = Some(self.create_event(g, actor)?);
            }
            CurationOp::SetNamespacePolicy { namespace, policy } => {
                self.set_namespace_policy(g, namespace, *policy, actor)?;
            }
            CurationOp::AddExternalId { entity, id } => {
                self.add_external_id(g, *entity, id.clone(), actor)?;
            }
            CurationOp::RemoveExternalId { entity, id } => {
                self.remove_external_id(g, *entity, id, actor)?;
            }
            CurationOp::AddAlias { player, alias } => {
                self.add_alias(g, *player, alias.clone(), actor)?;
            }
            CurationOp::RemoveAlias { player, name } => {
                self.remove_alias(g, *player, name, actor)?;
            }
            CurationOp::AddLink {
                link: _,
                kind,
                a,
                b,
                confidence,
                source,
            } => {
                done.link =
                    Some(self.add_link(g, kind.clone(), *a, *b, *confidence, source, actor)?);
            }
            CurationOp::RemoveLink { link } => self.remove_link(g, *link, actor)?,
            CurationOp::AttributeMention {
                version,
                color,
                order,
                player,
            } => {
                self.attribute_mention(g, *version, *color, *order, *player, actor)?;
            }
            CurationOp::DetachMention {
                version,
                color,
                order,
            } => {
                self.detach_mention(g, *version, *color, *order, actor)?;
            }
            CurationOp::ActivateVersion { game, version } => {
                self.activate_version(g, *game, *version, actor)?;
            }
            CurationOp::RetireGame { game } => self.retire_game(g, *game, actor)?,
            CurationOp::Correction { .. } => {
                return Err(StoreError::Invalid(
                    "a correction carries a source: import it as a correction".into(),
                ));
            }
        }
        Ok(done)
    }

    /// Bytes of a stored source by SHA-256 (hex), for replays.
    #[must_use]
    pub fn source_bytes(&self, sha256: &str) -> Option<Vec<u8>> {
        let sha = super::unhex::<32>(sha256)?;
        std::fs::read(self.source_path(&sha)).ok()
    }
}
