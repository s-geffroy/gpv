//! Primitives for external curation (spec v2.1 §3.2, CUR01–CUR05, AT39).
//!
//! Curation (matching duplicates across sources, player and event
//! identity, editorial corrections) is done outside GP-V. GP-V gives the
//! primitives to write it safely under the single writer: external
//! identifiers, reversible typed links, attribution of mentions to player
//! entities, explicit activation and withdrawal of versions, corrections as
//! new versions, and an append-only journal.
//!
//! Invariants: nothing is merged physically, no identifier is reassigned,
//! every operation carries the generation it was prepared on and fails if
//! it is stale, and every operation publishes a new generation and one
//! journal entry. The journal names persons only by internal identifiers;
//! its free fields (reason, external identifier values) are subject to the
//! purge of FIN24 (slice S2).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Read;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::catalog::{
    Catalog, CatalogError, CorrectionTarget, EVENT, GameId, ImportPolicy, LINK, PLAYER, SourceId,
    SourceMeta, VersionId,
};
use crate::meta::ExternalId;

/// Identifier of a player entity (created by curation only).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PlayerId(pub u64);

/// Identifier of an event entity (created by curation only).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EventId(pub u64);

/// Identifier of a link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct LinkId(pub u64);

/// An entity that curation can describe or link.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Entity {
    /// A player entity.
    Player(PlayerId),
    /// An event entity.
    Event(EventId),
    /// A game.
    Game(GameId),
    /// A source.
    Source(SourceId),
}

/// Side of a game.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Color {
    /// White.
    White,
    /// Black.
    Black,
}

/// Kind of a link (CUR02). Game kinds link games; `SameEntity` links two
/// players or two events; `Custom` kinds are namespaced by the adopter.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum LinkKind {
    /// Same encounter (the same game recorded in two sources).
    SameEncounter,
    /// `a` is a duplicate of `b`.
    DuplicateOf,
    /// `a` corrects `b`.
    CorrectionOf,
    /// `a` is a fragment of `b`.
    FragmentOf,
    /// `a` continues `b` (adjourned game).
    ContinuationOf,
    /// `a` is a replay of `b`.
    Replayed,
    /// Two players or two events are the same entity.
    SameEntity,
    /// Adopter-defined kind, `namespace:name`.
    Custom(String),
}

impl LinkKind {
    pub(crate) const fn is_game_kind(&self) -> bool {
        matches!(
            self,
            Self::SameEncounter
                | Self::DuplicateOf
                | Self::CorrectionOf
                | Self::FragmentOf
                | Self::ContinuationOf
                | Self::Replayed
        )
    }
}

/// Uniqueness policy of an external identifier namespace (CUR01).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Uniqueness {
    /// Several entities may share a value; conflicts are reported.
    #[default]
    Signal,
    /// A value identifies at most one entity of a kind; conflicts are refused.
    Refuse,
}

/// A link between two entities.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    /// Identifier.
    pub id: LinkId,
    /// Kind.
    pub kind: LinkKind,
    /// From.
    pub a: Entity,
    /// To.
    pub b: Entity,
    /// Declared confidence, 0–100.
    pub confidence: Option<u8>,
    /// Source of the assertion (free text, subject to purge).
    pub source: String,
    /// Generation that created it.
    pub created: u64,
    /// Generation that removed it, if removed.
    pub removed: Option<u64>,
}

/// A journalled curation operation. Persons appear only through internal
/// identifiers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CurationOp {
    /// A documented name attached to a player entity (DQ04).
    AddAlias {
        /// Player.
        player: PlayerId,
        /// Name, kind and source.
        alias: Alias,
    },
    /// A name detached from a player entity.
    RemoveAlias {
        /// Player.
        player: PlayerId,
        /// Name, as attached.
        name: String,
    },
    /// A player entity was created.
    CreatePlayer {
        /// New identifier.
        player: PlayerId,
    },
    /// An event entity was created.
    CreateEvent {
        /// New identifier.
        event: EventId,
    },
    /// Uniqueness policy of a namespace.
    SetNamespacePolicy {
        /// Namespace.
        namespace: String,
        /// Policy.
        policy: Uniqueness,
    },
    /// External identifier attached.
    AddExternalId {
        /// Entity.
        entity: Entity,
        /// Identifier.
        id: ExternalId,
    },
    /// External identifier detached.
    RemoveExternalId {
        /// Entity.
        entity: Entity,
        /// Identifier.
        id: ExternalId,
    },
    /// Link created.
    AddLink {
        /// New identifier.
        link: LinkId,
        /// Kind.
        kind: LinkKind,
        /// From.
        a: Entity,
        /// To.
        b: Entity,
        /// Confidence.
        confidence: Option<u8>,
        /// Source of the assertion.
        source: String,
    },
    /// Link removed.
    RemoveLink {
        /// Link.
        link: LinkId,
    },
    /// A mention was attributed to a player entity.
    AttributeMention {
        /// Version.
        version: VersionId,
        /// Side.
        color: Color,
        /// Order of the mention on its side.
        order: usize,
        /// Player.
        player: PlayerId,
    },
    /// A mention was detached from its player entity.
    DetachMention {
        /// Version.
        version: VersionId,
        /// Side.
        color: Color,
        /// Order.
        order: usize,
    },
    /// A version was activated.
    ActivateVersion {
        /// Game.
        game: GameId,
        /// Version.
        version: VersionId,
    },
    /// The game was withdrawn (no active version); reversible.
    RetireGame {
        /// Game.
        game: GameId,
    },
    /// A correction was imported as a new version.
    Correction {
        /// Game.
        game: GameId,
        /// Version corrected.
        corrects: VersionId,
        /// New version.
        version: VersionId,
        /// SHA-256 (hex) of the correction source.
        source_sha256: String,
        /// Origin of the correction source.
        origin: String,
        /// Whether the new version was activated.
        activate: bool,
    },
}

/// Kind of a documented player name (DQ04).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AliasKind {
    /// Reference name of the entity (at most one per player).
    Primary,
    /// Other spelling (`Capablanca, J.R.`).
    Variant,
    /// Transliteration from another script (`Kasparov` / `Каспаров`).
    Transliteration,
    /// Former name (change of name, of federation).
    Former,
    /// Anything else, said in the source.
    Other,
}

impl AliasKind {
    /// Stable name (journal, CLI).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Primary => "primary",
            Self::Variant => "variant",
            Self::Transliteration => "transliteration",
            Self::Former => "former",
            Self::Other => "other",
        }
    }

    /// Parses [`AliasKind::name`].
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::Primary,
            Self::Variant,
            Self::Transliteration,
            Self::Former,
            Self::Other,
        ]
        .into_iter()
        .find(|k| k.name() == text)
    }
}

/// A documented name of a player entity (DQ04). The name is kept as
/// given; comparisons use its search normalisation
/// ([`crate::meta::normalize_name`]), which is never an identity.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Alias {
    /// Name as given.
    pub name: String,
    /// Kind.
    pub kind: AliasKind,
    /// Where the name is documented (free text, subject to purge).
    pub source: String,
}

/// One journal entry (CUR05).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalEntry {
    /// Sequence number from 0.
    pub seq: u64,
    /// Generation published by the operation.
    pub generation: u64,
    /// Operation.
    pub op: CurationOp,
    /// Operator identifier (not a name).
    pub author: String,
    /// Reason (free text, subject to purge).
    pub reason: String,
    /// Hash of the previous entry (hex), empty for the first.
    pub prev_hash: String,
    /// SHA-256 (hex) of this entry without this field.
    pub hash: String,
}

#[derive(Serialize)]
struct EntryBody<'a> {
    seq: u64,
    generation: u64,
    op: &'a CurationOp,
    author: &'a str,
    reason: &'a str,
    prev_hash: &'a str,
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn entry_hash(e: &JournalEntry) -> Result<String, CatalogError> {
    let body = EntryBody {
        seq: e.seq,
        generation: e.generation,
        op: &e.op,
        author: &e.author,
        reason: &e.reason,
        prev_hash: &e.prev_hash,
    };
    let json = serde_json::to_vec(&body).map_err(|err| CatalogError::Invalid(err.to_string()))?;
    Ok(hex(&Sha256::digest(json)))
}

/// Who performs an operation and why (journalled).
#[derive(Clone, Debug, Default)]
pub struct Actor {
    /// Operator identifier (not a name).
    pub author: String,
    /// Reason.
    pub reason: String,
}

/// Which links a query applies (CUR02): none by default.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum LinkScope {
    /// Ignore links: the default semantics, unchanged by curation.
    #[default]
    None,
    /// Follow the active links of these kinds.
    Kinds(Vec<LinkKind>),
}

/// Curation state held by the catalogue.
#[derive(Debug, Default)]
pub struct CurationState {
    players: BTreeSet<PlayerId>,
    events: BTreeSet<EventId>,
    external: BTreeMap<Entity, BTreeSet<ExternalId>>,
    /// Documented names: player → normalised name → alias.
    aliases: BTreeMap<PlayerId, BTreeMap<String, Alias>>,
    policies: BTreeMap<String, Uniqueness>,
    links: BTreeMap<LinkId, Link>,
    attributions: BTreeMap<(VersionId, Color, usize), PlayerId>,
    journal: Vec<JournalEntry>,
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

impl Catalog {
    fn begin(&self, expected: u64) -> Result<u64, CatalogError> {
        if expected != self.generation {
            return Err(CatalogError::Stale {
                expected,
                current: self.generation,
            });
        }
        self.generation
            .checked_add(1)
            .ok_or(CatalogError::Overflow("generation"))
    }

    fn commit(
        &mut self,
        generation: u64,
        op: CurationOp,
        actor: &Actor,
    ) -> Result<(), CatalogError> {
        let seq = self.curation.journal.len() as u64;
        let prev_hash = self
            .curation
            .journal
            .last()
            .map(|e| e.hash.clone())
            .unwrap_or_default();
        let mut entry = JournalEntry {
            seq,
            generation,
            op,
            author: actor.author.clone(),
            reason: actor.reason.clone(),
            prev_hash,
            hash: String::new(),
        };
        entry.hash = entry_hash(&entry)?;
        self.curation.journal.push(entry);
        self.generation = generation;
        Ok(())
    }

    fn exists(&self, entity: Entity) -> bool {
        match entity {
            Entity::Player(p) => self.curation.players.contains(&p),
            Entity::Event(e) => self.curation.events.contains(&e),
            Entity::Game(g) => self.games.contains_key(&g),
            Entity::Source(s) => self.sources.contains_key(&s),
        }
    }

    fn require(&self, entity: Entity) -> Result<(), CatalogError> {
        if self.exists(entity) {
            Ok(())
        } else {
            Err(CatalogError::Invalid(format!("unknown entity {entity:?}")))
        }
    }

    /// Creates a player entity. Its names come from the mentions attributed
    /// to it; it stores none itself.
    ///
    /// # Errors
    /// Stale generation, identifier exhaustion.
    pub fn create_player(
        &mut self,
        expected: u64,
        actor: &Actor,
    ) -> Result<PlayerId, CatalogError> {
        let generation = self.begin(expected)?;
        let player = PlayerId(self.next(PLAYER, "player")?);
        self.curation.players.insert(player);
        self.commit(generation, CurationOp::CreatePlayer { player }, actor)?;
        Ok(player)
    }

    /// Attaches a documented name to a player entity (DQ04). Another
    /// player may hold the same name (homonyms): it is returned, never
    /// refused.
    ///
    /// # Errors
    /// Stale generation, unknown player, empty name, name already
    /// attached to this player, second primary name.
    pub fn add_alias(
        &mut self,
        expected: u64,
        player: PlayerId,
        alias: Alias,
        actor: &Actor,
    ) -> Result<Vec<PlayerId>, CatalogError> {
        let generation = self.begin(expected)?;
        self.require(Entity::Player(player))?;
        let key = crate::meta::normalize_name(&alias.name);
        if key.is_empty() {
            return Err(CatalogError::Invalid("empty name".into()));
        }
        let names = self.curation.aliases.entry(player).or_default();
        if names.contains_key(&key) {
            return Err(CatalogError::Invalid("name already attached".into()));
        }
        if alias.kind == AliasKind::Primary && names.values().any(|a| a.kind == AliasKind::Primary)
        {
            return Err(CatalogError::Invalid(
                "the player has a primary name".into(),
            ));
        }
        names.insert(key.clone(), alias.clone());
        let homonyms = self.players_named(&alias.name);
        self.commit(generation, CurationOp::AddAlias { player, alias }, actor)?;
        Ok(homonyms.into_iter().filter(|p| *p != player).collect())
    }

    /// Detaches a documented name.
    ///
    /// # Errors
    /// Stale generation, name not attached.
    pub fn remove_alias(
        &mut self,
        expected: u64,
        player: PlayerId,
        name: &str,
        actor: &Actor,
    ) -> Result<(), CatalogError> {
        let generation = self.begin(expected)?;
        let key = crate::meta::normalize_name(name);
        if self
            .curation
            .aliases
            .get_mut(&player)
            .and_then(|n| n.remove(&key))
            .is_none()
        {
            return Err(CatalogError::Invalid("name not attached".into()));
        }
        self.commit(
            generation,
            CurationOp::RemoveAlias {
                player,
                name: name.to_string(),
            },
            actor,
        )
    }

    /// Creates an event entity.
    ///
    /// # Errors
    /// Stale generation, identifier exhaustion.
    pub fn create_event(&mut self, expected: u64, actor: &Actor) -> Result<EventId, CatalogError> {
        let generation = self.begin(expected)?;
        let event = EventId(self.next(EVENT, "event")?);
        self.curation.events.insert(event);
        self.commit(generation, CurationOp::CreateEvent { event }, actor)?;
        Ok(event)
    }

    /// Sets the uniqueness policy of a namespace.
    ///
    /// # Errors
    /// Stale generation.
    pub fn set_namespace_policy(
        &mut self,
        expected: u64,
        namespace: &str,
        policy: Uniqueness,
        actor: &Actor,
    ) -> Result<(), CatalogError> {
        let generation = self.begin(expected)?;
        self.curation.policies.insert(namespace.to_string(), policy);
        self.commit(
            generation,
            CurationOp::SetNamespacePolicy {
                namespace: namespace.to_string(),
                policy,
            },
            actor,
        )
    }

    /// Attaches an external identifier (CUR01). Returns the other entities
    /// of the same kind already holding it (conflicts); under
    /// [`Uniqueness::Refuse`] a conflict is an error.
    ///
    /// # Errors
    /// Stale generation, unknown entity, refused conflict.
    pub fn add_external_id(
        &mut self,
        expected: u64,
        entity: Entity,
        id: ExternalId,
        actor: &Actor,
    ) -> Result<Vec<Entity>, CatalogError> {
        let generation = self.begin(expected)?;
        self.require(entity)?;
        if id.namespace.is_empty() || id.value.is_empty() {
            return Err(CatalogError::Invalid("empty namespace or value".into()));
        }
        let conflicts: Vec<Entity> = self
            .curation
            .external
            .iter()
            .filter(|(e, ids)| **e != entity && same_type(**e, entity) && ids.contains(&id))
            .map(|(e, _)| *e)
            .collect();
        let policy = self
            .curation
            .policies
            .get(&id.namespace)
            .copied()
            .unwrap_or_default();
        if policy == Uniqueness::Refuse && !conflicts.is_empty() {
            return Err(CatalogError::Conflict(format!(
                "{}:{} already held by {:?}",
                id.namespace, id.value, conflicts
            )));
        }
        if !self
            .curation
            .external
            .entry(entity)
            .or_default()
            .insert(id.clone())
        {
            return Err(CatalogError::Invalid("identifier already attached".into()));
        }
        self.commit(generation, CurationOp::AddExternalId { entity, id }, actor)?;
        Ok(conflicts)
    }

    /// Detaches an external identifier.
    ///
    /// # Errors
    /// Stale generation, identifier not attached.
    pub fn remove_external_id(
        &mut self,
        expected: u64,
        entity: Entity,
        id: &ExternalId,
        actor: &Actor,
    ) -> Result<(), CatalogError> {
        let generation = self.begin(expected)?;
        if !self
            .curation
            .external
            .get_mut(&entity)
            .is_some_and(|ids| ids.remove(id))
        {
            return Err(CatalogError::Invalid("identifier not attached".into()));
        }
        self.commit(
            generation,
            CurationOp::RemoveExternalId {
                entity,
                id: id.clone(),
            },
            actor,
        )
    }

    /// Creates a typed link (CUR02). Nothing is merged; queries apply links
    /// only when asked.
    ///
    /// # Errors
    /// Stale generation, unknown entity, kind not valid for the entities.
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
    ) -> Result<LinkId, CatalogError> {
        let generation = self.begin(expected)?;
        self.require(a)?;
        self.require(b)?;
        if a == b {
            return Err(CatalogError::Invalid("link to itself".into()));
        }
        let valid = match &kind {
            k if k.is_game_kind() => matches!((a, b), (Entity::Game(_), Entity::Game(_))),
            LinkKind::SameEntity => {
                matches!(
                    (a, b),
                    (Entity::Player(_), Entity::Player(_)) | (Entity::Event(_), Entity::Event(_))
                )
            }
            LinkKind::Custom(name) => name.contains(':') && same_type(a, b),
            _ => false,
        };
        if !valid {
            return Err(CatalogError::Invalid(format!(
                "{kind:?} cannot link {a:?} and {b:?}"
            )));
        }
        if confidence.is_some_and(|c| c > 100) {
            return Err(CatalogError::Invalid("confidence above 100".into()));
        }
        let link = LinkId(self.next(LINK, "link")?);
        self.curation.links.insert(
            link,
            Link {
                id: link,
                kind: kind.clone(),
                a,
                b,
                confidence,
                source: source.to_string(),
                created: generation,
                removed: None,
            },
        );
        self.commit(
            generation,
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

    /// Removes a link (it stays in the journal and in [`Catalog::link`]).
    ///
    /// # Errors
    /// Stale generation, unknown or already removed link.
    pub fn remove_link(
        &mut self,
        expected: u64,
        link: LinkId,
        actor: &Actor,
    ) -> Result<(), CatalogError> {
        let generation = self.begin(expected)?;
        match self.curation.links.get_mut(&link) {
            Some(l) if l.removed.is_none() => l.removed = Some(generation),
            _ => return Err(CatalogError::Invalid("no such active link".into())),
        }
        self.commit(generation, CurationOp::RemoveLink { link }, actor)
    }

    fn mention_exists(&self, version: VersionId, color: Color, order: usize) -> bool {
        self.versions.get(&version).is_some_and(|v| {
            let side = match color {
                Color::White => &v.meta.white,
                Color::Black => &v.meta.black,
            };
            order < side.mentions.len()
        })
    }

    /// Attributes a mention (version, side, order) to a player entity; this
    /// is how homonyms are separated (CUR02).
    ///
    /// # Errors
    /// Stale generation, unknown mention or player.
    pub fn attribute_mention(
        &mut self,
        expected: u64,
        version: VersionId,
        color: Color,
        order: usize,
        player: PlayerId,
        actor: &Actor,
    ) -> Result<(), CatalogError> {
        let generation = self.begin(expected)?;
        self.require(Entity::Player(player))?;
        if !self.mention_exists(version, color, order) {
            return Err(CatalogError::Invalid("unknown mention".into()));
        }
        self.curation
            .attributions
            .insert((version, color, order), player);
        self.commit(
            generation,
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
    /// Stale generation, mention not attributed.
    pub fn detach_mention(
        &mut self,
        expected: u64,
        version: VersionId,
        color: Color,
        order: usize,
        actor: &Actor,
    ) -> Result<(), CatalogError> {
        let generation = self.begin(expected)?;
        if self
            .curation
            .attributions
            .remove(&(version, color, order))
            .is_none()
        {
            return Err(CatalogError::Invalid("mention not attributed".into()));
        }
        self.commit(
            generation,
            CurationOp::DetachMention {
                version,
                color,
                order,
            },
            actor,
        )
    }

    /// Activates a version of a game (CUR03, A03).
    ///
    /// # Errors
    /// Stale generation, version not of this game, already active.
    pub fn activate_version(
        &mut self,
        expected: u64,
        game: GameId,
        version: VersionId,
        actor: &Actor,
    ) -> Result<(), CatalogError> {
        let generation = self.begin(expected)?;
        if self.versions.get(&version).is_none_or(|v| v.game != game) {
            return Err(CatalogError::Invalid(
                "version does not belong to game".into(),
            ));
        }
        if self.active.get(&game) == Some(&version) {
            return Err(CatalogError::Invalid("version already active".into()));
        }
        self.active.insert(game, version);
        self.commit(
            generation,
            CurationOp::ActivateVersion { game, version },
            actor,
        )
    }

    /// Withdraws a game: it keeps its versions but has none active
    /// (FIN02); [`Catalog::activate_version`] reverts it.
    ///
    /// # Errors
    /// Stale generation, game without active version.
    pub fn retire_game(
        &mut self,
        expected: u64,
        game: GameId,
        actor: &Actor,
    ) -> Result<(), CatalogError> {
        let generation = self.begin(expected)?;
        if self.active.remove(&game).is_none() {
            return Err(CatalogError::Invalid("game has no active version".into()));
        }
        self.commit(generation, CurationOp::RetireGame { game }, actor)
    }

    /// Imports a correction of `corrects` (headers, moves, annotations) as
    /// a new version of `game`, linked to it, with its own source and
    /// provenance (CUR04). The original stays available.
    ///
    /// # Errors
    /// Stale generation, wrong version, input not exactly one valid game.
    #[allow(clippy::too_many_arguments)]
    pub fn import_correction<R: Read>(
        &mut self,
        expected: u64,
        game: GameId,
        corrects: VersionId,
        input: R,
        meta: SourceMeta,
        policy: &ImportPolicy,
        activate: bool,
        actor: &Actor,
    ) -> Result<VersionId, CatalogError> {
        self.begin(expected)?;
        if self.versions.get(&corrects).is_none_or(|v| v.game != game) {
            return Err(CatalogError::Invalid(
                "corrected version does not belong to game".into(),
            ));
        }
        let origin = meta.origin.clone();
        let strict = ImportPolicy {
            strict: true,
            ..*policy
        };
        let report = self.import_inner(
            input,
            meta,
            &strict,
            Some(CorrectionTarget {
                game,
                corrects,
                activate,
            }),
        )?;
        let version = report
            .last_version
            .ok_or(CatalogError::Correction("nothing published"))?;
        let source_sha256 = self
            .sources
            .get(&report.source)
            .map(|s| hex(&s.sha256))
            .unwrap_or_default();
        // The import published generation `g`; the journal entry records it.
        let generation = self.generation;
        let seq = self.curation.journal.len() as u64;
        let prev_hash = self
            .curation
            .journal
            .last()
            .map(|e| e.hash.clone())
            .unwrap_or_default();
        let mut entry = JournalEntry {
            seq,
            generation,
            op: CurationOp::Correction {
                game,
                corrects,
                version,
                source_sha256,
                origin,
                activate,
            },
            author: actor.author.clone(),
            reason: actor.reason.clone(),
            prev_hash,
            hash: String::new(),
        };
        entry.hash = entry_hash(&entry)?;
        self.curation.journal.push(entry);
        Ok(version)
    }

    // ----- queries -----

    /// Player entities.
    pub fn players(&self) -> impl Iterator<Item = PlayerId> + '_ {
        self.curation.players.iter().copied()
    }

    /// Documented names of a player, in normalised-name order.
    #[must_use]
    pub fn aliases(&self, player: PlayerId) -> Vec<Alias> {
        self.curation
            .aliases
            .get(&player)
            .map(|n| n.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Players with a documented name equal to `name` after search
    /// normalisation; more than one is an ambiguity, exposed as such.
    #[must_use]
    pub fn players_named(&self, name: &str) -> Vec<PlayerId> {
        let key = crate::meta::normalize_name(name);
        self.curation
            .aliases
            .iter()
            .filter(|(_, n)| n.contains_key(&key))
            .map(|(p, _)| *p)
            .collect()
    }

    /// External identifiers attached to an entity by curation.
    #[must_use]
    pub fn external_ids(&self, entity: Entity) -> Vec<ExternalId> {
        self.curation
            .external
            .get(&entity)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Entities holding an external identifier: attached by curation, or,
    /// for games, read from the headers of their active version (CUR01).
    #[must_use]
    pub fn find_external(&self, id: &ExternalId) -> Vec<Entity> {
        let mut found: BTreeSet<Entity> = self
            .curation
            .external
            .iter()
            .filter(|(_, ids)| ids.contains(id))
            .map(|(e, _)| *e)
            .collect();
        for version in self.active_versions() {
            if version.meta.external.contains(id) {
                found.insert(Entity::Game(version.game));
            }
        }
        found.into_iter().collect()
    }

    /// A link, active or removed.
    #[must_use]
    pub fn link(&self, id: LinkId) -> Option<&Link> {
        self.curation.links.get(&id)
    }

    /// Active links touching an entity.
    #[must_use]
    pub fn links_of(&self, entity: Entity) -> Vec<&Link> {
        self.curation
            .links
            .values()
            .filter(|l| l.removed.is_none() && (l.a == entity || l.b == entity))
            .collect()
    }

    fn component(&self, start: Entity, scope: &LinkScope) -> BTreeSet<Entity> {
        let mut seen = BTreeSet::from([start]);
        let LinkScope::Kinds(kinds) = scope else {
            return seen;
        };
        let mut queue = VecDeque::from([start]);
        while let Some(e) = queue.pop_front() {
            for l in self.curation.links.values() {
                if l.removed.is_some() || !kinds.contains(&l.kind) {
                    continue;
                }
                let other = if l.a == e {
                    l.b
                } else if l.b == e {
                    l.a
                } else {
                    continue;
                };
                if seen.insert(other) {
                    queue.push_back(other);
                }
            }
        }
        seen
    }

    /// Games reachable from `game` through the active links of `scope`
    /// (always contains `game`).
    #[must_use]
    pub fn linked_games(&self, game: GameId, scope: &LinkScope) -> BTreeSet<GameId> {
        self.component(Entity::Game(game), scope)
            .into_iter()
            .filter_map(|e| {
                if let Entity::Game(g) = e {
                    Some(g)
                } else {
                    None
                }
            })
            .collect()
    }

    /// Versions with a mention attributed to `player`, or, with
    /// `SameEntity` in scope, to a player linked to it.
    #[must_use]
    pub fn player_versions(&self, player: PlayerId, scope: &LinkScope) -> BTreeSet<VersionId> {
        let players: BTreeSet<PlayerId> = self
            .component(Entity::Player(player), scope)
            .into_iter()
            .filter_map(|e| {
                if let Entity::Player(p) = e {
                    Some(p)
                } else {
                    None
                }
            })
            .collect();
        self.curation
            .attributions
            .iter()
            .filter(|(_, p)| players.contains(p))
            .map(|((v, _, _), _)| *v)
            .collect()
    }

    /// Player entity of a mention, if attributed.
    #[must_use]
    pub fn attribution(&self, version: VersionId, color: Color, order: usize) -> Option<PlayerId> {
        self.curation
            .attributions
            .get(&(version, color, order))
            .copied()
    }

    /// Curation journal.
    #[must_use]
    pub fn curation_journal(&self) -> &[JournalEntry] {
        &self.curation.journal
    }

    /// Journal as JSON lines (CUR05 export).
    ///
    /// # Errors
    /// Serialisation failure.
    pub fn export_curation_journal(&self) -> Result<String, CatalogError> {
        let mut out = String::new();
        for e in &self.curation.journal {
            out.push_str(
                &serde_json::to_string(e).map_err(|err| CatalogError::Invalid(err.to_string()))?,
            );
            out.push('\n');
        }
        Ok(out)
    }

    /// Verifies the hash chain of a journal.
    #[must_use]
    pub fn verify_journal(entries: &[JournalEntry]) -> bool {
        let mut prev = String::new();
        for (i, e) in entries.iter().enumerate() {
            if e.seq != i as u64
                || e.prev_hash != prev
                || entry_hash(e).ok().as_deref() != Some(e.hash.as_str())
            {
                return false;
            }
            prev.clone_from(&e.hash);
        }
        true
    }

    /// Replays a journal on a restored catalogue (CUR05). Each operation
    /// must yield the same identifiers as recorded; correction sources are
    /// fetched by SHA-256 through `source`.
    ///
    /// # Errors
    /// Broken hash chain, divergent identifiers, invalid operation.
    pub fn replay_curation(
        &mut self,
        entries: &[JournalEntry],
        source: impl Fn(&str) -> Option<Vec<u8>>,
        policy: &ImportPolicy,
    ) -> Result<(), CatalogError> {
        if !Self::verify_journal(entries) {
            return Err(CatalogError::Invalid("journal hash chain broken".into()));
        }
        let diverge = |what: &str| CatalogError::Invalid(format!("replay diverges: {what}"));
        for e in entries {
            let actor = Actor {
                author: e.author.clone(),
                reason: e.reason.clone(),
            };
            let g = self.generation;
            match &e.op {
                CurationOp::CreatePlayer { player } => {
                    if self.create_player(g, &actor)? != *player {
                        return Err(diverge("player id"));
                    }
                }
                CurationOp::CreateEvent { event } => {
                    if self.create_event(g, &actor)? != *event {
                        return Err(diverge("event id"));
                    }
                }
                CurationOp::SetNamespacePolicy { namespace, policy } => {
                    self.set_namespace_policy(g, namespace, *policy, &actor)?;
                }
                CurationOp::AddExternalId { entity, id } => {
                    self.add_external_id(g, *entity, id.clone(), &actor)?;
                }
                CurationOp::RemoveExternalId { entity, id } => {
                    self.remove_external_id(g, *entity, id, &actor)?
                }
                CurationOp::AddAlias { player, alias } => {
                    self.add_alias(g, *player, alias.clone(), &actor)?;
                }
                CurationOp::RemoveAlias { player, name } => {
                    self.remove_alias(g, *player, name, &actor)?;
                }
                CurationOp::AddLink {
                    link,
                    kind,
                    a,
                    b,
                    confidence,
                    source,
                } => {
                    if self.add_link(g, kind.clone(), *a, *b, *confidence, source, &actor)? != *link
                    {
                        return Err(diverge("link id"));
                    }
                }
                CurationOp::RemoveLink { link } => self.remove_link(g, *link, &actor)?,
                CurationOp::AttributeMention {
                    version,
                    color,
                    order,
                    player,
                } => {
                    self.attribute_mention(g, *version, *color, *order, *player, &actor)?;
                }
                CurationOp::DetachMention {
                    version,
                    color,
                    order,
                } => {
                    self.detach_mention(g, *version, *color, *order, &actor)?;
                }
                CurationOp::ActivateVersion { game, version } => {
                    self.activate_version(g, *game, *version, &actor)?
                }
                CurationOp::RetireGame { game } => self.retire_game(g, *game, &actor)?,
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
                        return Err(diverge("version id"));
                    }
                }
            }
            if self.generation != e.generation {
                return Err(diverge("generation"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::ImportPolicy;

    const CORPUS: &[u8] = b"[Event \"Paris\"]\n[White \"Morphy, Paul\"]\n[Black \"Duke Karl / Count Isouard\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 d6 3. d4 Bg4 *\n\n\
[Event \"Paris (copy)\"]\n[White \"Morphy, P.\"]\n[Black \"Allies\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 d6 3. d4 Bg4 *\n\n\
[Event \"London\"]\n[White \"Morphy, Paul\"]\n[Black \"Lowenthal\"]\n[Result \"1-0\"]\n\n1. e4 c5 *\n";

    fn actor() -> Actor {
        Actor {
            author: "op-1".into(),
            reason: "test".into(),
        }
    }

    fn loaded() -> Catalog {
        let mut c = Catalog::new([1; 16]);
        c.import(
            CORPUS,
            SourceMeta {
                origin: "corpus.pgn".into(),
                ..SourceMeta::default()
            },
            &ImportPolicy::default(),
        )
        .unwrap();
        c
    }

    fn game_ids(c: &Catalog) -> Vec<GameId> {
        c.active_versions().map(|v| v.game).collect()
    }

    #[test]
    fn stale_writes_are_refused() {
        let mut c = loaded();
        let g = c.generation();
        c.create_player(g, &actor()).unwrap();
        assert!(matches!(
            c.create_player(g, &actor()),
            Err(CatalogError::Stale { .. })
        ));
        assert_eq!(c.curation_journal().len(), 1);
    }

    #[test]
    fn external_ids_and_uniqueness() {
        let mut c = loaded();
        let p1 = c.create_player(c.generation(), &actor()).unwrap();
        let p2 = c.create_player(c.generation(), &actor()).unwrap();
        let fide = ExternalId {
            namespace: "fide".into(),
            value: "100".into(),
        };
        assert!(
            c.add_external_id(c.generation(), Entity::Player(p1), fide.clone(), &actor())
                .unwrap()
                .is_empty()
        );
        // Signal (default): accepted, conflict reported.
        assert_eq!(
            c.add_external_id(c.generation(), Entity::Player(p2), fide.clone(), &actor())
                .unwrap(),
            vec![Entity::Player(p1)]
        );
        c.remove_external_id(c.generation(), Entity::Player(p2), &fide, &actor())
            .unwrap();
        c.set_namespace_policy(c.generation(), "fide", Uniqueness::Refuse, &actor())
            .unwrap();
        assert!(matches!(
            c.add_external_id(c.generation(), Entity::Player(p2), fide.clone(), &actor()),
            Err(CatalogError::Conflict(_))
        ));
        assert_eq!(c.find_external(&fide), vec![Entity::Player(p1)]);
    }

    #[test]
    fn links_are_reversible_and_scoped() {
        let mut c = loaded();
        let games = game_ids(&c);
        let (g0, g1, g2) = (games[0], games[1], games[2]);
        let l = c
            .add_link(
                c.generation(),
                LinkKind::SameEncounter,
                Entity::Game(g1),
                Entity::Game(g0),
                Some(90),
                "twic 1858",
                &actor(),
            )
            .unwrap();
        // Default scope: no change of semantics.
        assert_eq!(c.linked_games(g0, &LinkScope::None), BTreeSet::from([g0]));
        let scope = LinkScope::Kinds(vec![LinkKind::SameEncounter]);
        assert_eq!(c.linked_games(g0, &scope), BTreeSet::from([g0, g1]));
        assert_eq!(c.linked_games(g2, &scope), BTreeSet::from([g2]));
        // Nothing merged: three games, three active versions, ids unchanged.
        assert_eq!(game_ids(&c), games);
        c.remove_link(c.generation(), l, &actor()).unwrap();
        assert_eq!(c.linked_games(g0, &scope), BTreeSet::from([g0]));
        assert!(c.link(l).unwrap().removed.is_some());
        // Kinds are checked.
        assert!(
            c.add_link(
                c.generation(),
                LinkKind::SameEntity,
                Entity::Game(g0),
                Entity::Game(g1),
                None,
                "",
                &actor()
            )
            .is_err()
        );
        assert!(
            c.add_link(
                c.generation(),
                LinkKind::Custom("nons".into()),
                Entity::Game(g0),
                Entity::Game(g1),
                None,
                "",
                &actor()
            )
            .is_err()
        );
    }

    #[test]
    fn homonyms_are_separated_by_attribution() {
        let mut c = loaded();
        let versions: Vec<VersionId> = c.active_versions().map(|v| v.id).collect();
        let morphy = c.create_player(c.generation(), &actor()).unwrap();
        let other = c.create_player(c.generation(), &actor()).unwrap();
        c.attribute_mention(
            c.generation(),
            versions[0],
            Color::White,
            0,
            morphy,
            &actor(),
        )
        .unwrap();
        c.attribute_mention(
            c.generation(),
            versions[1],
            Color::White,
            0,
            other,
            &actor(),
        )
        .unwrap();
        c.attribute_mention(
            c.generation(),
            versions[2],
            Color::White,
            0,
            morphy,
            &actor(),
        )
        .unwrap();
        assert_eq!(
            c.player_versions(morphy, &LinkScope::None),
            BTreeSet::from([versions[0], versions[2]])
        );
        c.add_link(
            c.generation(),
            LinkKind::SameEntity,
            Entity::Player(other),
            Entity::Player(morphy),
            None,
            "",
            &actor(),
        )
        .unwrap();
        let scope = LinkScope::Kinds(vec![LinkKind::SameEntity]);
        assert_eq!(
            c.player_versions(morphy, &scope),
            versions.iter().copied().collect()
        );
        assert!(
            c.attribute_mention(
                c.generation(),
                versions[0],
                Color::White,
                5,
                morphy,
                &actor()
            )
            .is_err()
        );
        c.detach_mention(c.generation(), versions[1], Color::White, 0, &actor())
            .unwrap();
        assert_eq!(c.attribution(versions[1], Color::White, 0), None);
    }

    #[test]
    fn correction_activation_and_withdrawal() {
        let mut c = loaded();
        let original = c.active_versions().next().unwrap().clone();
        let fixed = b"[Event \"Paris\"]\n[Site \"Paris Opera\"]\n[White \"Morphy, Paul\"]\n[Black \"Duke Karl / Count Isouard\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 d6 3. d4 Bg4 4. dxe5 *\n";
        let v = c
            .import_correction(
                c.generation(),
                original.game,
                original.id,
                &fixed[..],
                SourceMeta {
                    origin: "fix-1.pgn".into(),
                    ..SourceMeta::default()
                },
                &ImportPolicy::default(),
                false,
                &actor(),
            )
            .unwrap();
        assert_eq!(c.version(v).unwrap().corrects, Some(original.id));
        assert_eq!(
            c.game(original.game).unwrap().versions,
            vec![original.id, v]
        );
        // Not activated: the original stays active and consultable.
        assert_eq!(c.active_versions().next().unwrap().id, original.id);
        c.activate_version(c.generation(), original.game, v, &actor())
            .unwrap();
        assert_eq!(c.active_versions().next().unwrap().id, v);
        c.retire_game(c.generation(), original.game, &actor())
            .unwrap();
        assert_eq!(c.active_versions().count(), 2);
        c.activate_version(c.generation(), original.game, original.id, &actor())
            .unwrap();
        assert_eq!(c.active_versions().count(), 3);
        // A correction must hold exactly one valid game.
        let two = [&fixed[..], b"\n", &fixed[..]].concat();
        assert!(
            c.import_correction(
                c.generation(),
                original.game,
                original.id,
                &two[..],
                SourceMeta {
                    origin: "fix-2.pgn".into(),
                    ..SourceMeta::default()
                },
                &ImportPolicy::default(),
                false,
                &actor()
            )
            .is_err()
        );
    }

    /// AT39: curation, then restoration and replay of the journal.
    #[test]
    fn at39_journal_is_complete_and_replayable() {
        let mut c = loaded();
        let versions: Vec<VersionId> = c.active_versions().map(|v| v.id).collect();
        let games = game_ids(&c);
        let p = c.create_player(c.generation(), &actor()).unwrap();
        c.add_external_id(
            c.generation(),
            Entity::Player(p),
            ExternalId {
                namespace: "fide".into(),
                value: "1".into(),
            },
            &actor(),
        )
        .unwrap();
        c.attribute_mention(c.generation(), versions[0], Color::White, 0, p, &actor())
            .unwrap();
        c.add_link(
            c.generation(),
            LinkKind::DuplicateOf,
            Entity::Game(games[1]),
            Entity::Game(games[0]),
            Some(100),
            "manual",
            &actor(),
        )
        .unwrap();
        c.retire_game(c.generation(), games[1], &actor()).unwrap();
        let fixed = b"[Event \"London\"]\n[White \"Morphy, Paul\"]\n[Black \"Lowenthal, Johann\"]\n[Result \"1-0\"]\n\n1. e4 c5 *\n";
        c.import_correction(
            c.generation(),
            games[2],
            versions[2],
            &fixed[..],
            SourceMeta {
                origin: "fix.pgn".into(),
                ..SourceMeta::default()
            },
            &ImportPolicy::default(),
            true,
            &actor(),
        )
        .unwrap();

        let journal = c.curation_journal().to_vec();
        assert_eq!(journal.len(), 6);
        assert!(Catalog::verify_journal(&journal));
        let exported = c.export_curation_journal().unwrap();
        let parsed: Vec<JournalEntry> = exported
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(parsed, journal);
        let mut tampered = parsed.clone();
        tampered[1].reason = "edited".into();
        assert!(!Catalog::verify_journal(&tampered));

        // Restoration: the same imports, then the journal.
        let blobs: BTreeMap<String, Vec<u8>> =
            c.blobs.iter().map(|(k, v)| (hex(k), v.to_vec())).collect();
        let mut restored = loaded();
        restored
            .replay_curation(
                &parsed,
                |sha| blobs.get(sha).cloned(),
                &ImportPolicy::default(),
            )
            .unwrap();
        assert_eq!(restored.generation(), c.generation());
        let state = |x: &Catalog| {
            (
                x.active_versions()
                    .map(|v| (v.game, v.id))
                    .collect::<Vec<_>>(),
                x.links_of(Entity::Game(games[0]))
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>(),
                x.player_versions(p, &LinkScope::None),
                x.external_ids(Entity::Player(p)),
            )
        };
        assert_eq!(state(&restored), state(&c));
        assert_eq!(restored.curation_journal(), c.curation_journal());
    }
}
