//! Stable names at content boundaries, compact references inside one loaded catalog.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Item,
    Weapon,
    Armor,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Stack,
    Throwable,
    SpellItem,
    Equipment,
    Spell,
    Internal,
    Outfit,
    Accessory,
}

impl Role {
    pub fn kind(self) -> Kind {
        match self {
            Self::Stack | Self::Throwable | Self::SpellItem => Kind::Item,
            Self::Equipment | Self::Spell | Self::Internal => Kind::Weapon,
            Self::Outfit | Self::Accessory => Kind::Armor,
        }
    }
}

/// Detail-panel source only. These are references for the offline artwork
/// exporter, not images, world pickups, or a runtime Flash dependency.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Detail {
    Hidden,
    NoLabel,
    Outfit,
    Internal,
    Unresolved(Box<str>),
    Image {
        symbol: Box<str>,
        frame: u16,
        scale: f32,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Definition {
    pub name: Box<str>,
    pub variant: u8,
    pub role: Role,
    pub alicorn_only: bool,
    pub detail: Detail,
}

impl Definition {
    fn key(&self) -> (Kind, &str, u8) {
        (self.role.kind(), &self.name, self.variant)
    }
}

/// Not serialized. Saves should resolve by kind, name and variant on load.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Id {
    row: u32,
    base: u32,
}

impl Id {
    // An upgrade replaces the equipment in its original inventory slot.
    // Only the exact variant has the current condition and new-item mark.
    pub(crate) fn base(self) -> Self {
        Self {
            row: self.base,
            ..self
        }
    }
}

pub type Catalog = crate::content::Table<CatalogData>;

#[derive(Debug, PartialEq)]
pub struct CatalogData {
    entries: Vec<Definition>,
    ids: Vec<Id>,
}

impl Catalog {
    #[cfg(all(test, feature = "physics"))]
    pub(crate) fn fixture(items: &[(&str, Role)]) -> Self {
        Self::build(
            items
                .iter()
                .map(|&(name, role)| Definition {
                    name: name.into(),
                    variant: 0,
                    role,
                    alicorn_only: false,
                    detail: Detail::Hidden,
                })
                .collect(),
        )
        .unwrap()
    }

    pub fn build(mut entries: Vec<Definition>) -> Result<Self, String> {
        if entries.is_empty() {
            return Err("empty inventory table".into());
        }
        entries.sort_unstable_by(|a, b| a.key().cmp(&b.key()));
        // Variants are adjacent but their numbers need not be consecutive.
        let mut base = 0;
        let mut ids = Vec::with_capacity(entries.len());
        for (i, entry) in entries.iter().enumerate() {
            let row = u32::try_from(i).map_err(|_| "inventory table too large")?;
            let (kind, name, variant) = entry.key();
            if name.is_empty() || (i > 0 && entries[i - 1].key() == entry.key()) {
                return Err(format!("empty or duplicate key {:?}", entry.key()));
            }
            if let Detail::Image {
                symbol,
                frame,
                scale,
            } = &entry.detail
                && (symbol.is_empty() || *frame == 0 || !scale.is_finite() || *scale <= 0.)
            {
                return Err(format!("invalid preview for {:?}", entry.key()));
            }
            if variant == 0 {
                base = row;
            } else if entries[base as usize].key() != (kind, name, 0)
                || entries[base as usize].role != entry.role
            {
                return Err(format!("missing base for {:?}", entry.key()));
            }
            ids.push(Id { row, base });
        }
        let result = Self::from(CatalogData { entries, ids });
        for entry in &result.entries {
            let name = &entry.name;
            let linked = match entry.role {
                Role::SpellItem => Role::Spell,
                Role::Spell => Role::SpellItem,
                Role::Throwable => Role::Equipment,
                _ => continue,
            };
            if result
                .find(linked.kind(), name, 0)
                .map(|id| result.get(id).role)
                != Some(linked)
            {
                return Err(format!("missing {linked:?} for {name}"));
            }
        }
        Ok(result)
    }

    pub fn find(&self, kind: Kind, name: &str, variant: u8) -> Option<Id> {
        self.entries
            .binary_search_by(|entry| entry.key().cmp(&(kind, name, variant)))
            .ok()
            .map(|i| self.ids[i])
    }

    /// Item.itemTip resolves an untyped quest or dialogue grant. An item
    /// stack wins over the linked equipment entry with the same name.
    pub fn grant_id(&self, key: &str) -> Option<Id> {
        let (name, variant) = match key.split_once('^') {
            Some((name, tier)) => (name, tier.parse().ok()?),
            None => (key, 0),
        };
        [Kind::Item, Kind::Weapon, Kind::Armor]
            .into_iter()
            .filter_map(|kind| self.find(kind, name, variant))
            .find(|&id| !matches!(self.get(id).role, Role::Internal | Role::Spell))
    }

    pub fn get(&self, id: Id) -> &Definition {
        &self.entries[id.row as usize]
    }

    pub fn entries(&self) -> impl ExactSizeIterator<Item = (Id, &Definition)> {
        self.ids.iter().copied().zip(&self.entries)
    }

    pub fn encode(&self) -> Result<Vec<u8>, postcard::Error> {
        postcard::to_allocvec(&self.entries)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        let (entries, rest) = postcard::take_from_bytes(bytes).map_err(|e| e.to_string())?;
        if !rest.is_empty() {
            return Err("trailing inventory data".into());
        }
        Self::build(entries)
    }
}
