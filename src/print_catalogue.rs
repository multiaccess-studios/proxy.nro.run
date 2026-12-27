use std::collections::{BTreeSet, HashMap};

use anyhow::{Context, Result, ensure};

use crate::{
    ActiveState, AlternateFaceMetadata, CardImage, FilledCardSlot, MultiLibrary, PrintFile, Title,
    proxy_consumer::sha256, resolve_image_url,
};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PrintImage {
    Official {
        url: String,
        bytes: u64,
        digest: String,
    },
    Local(String),
    Legacy(String),
}

impl PrintImage {
    pub fn url(&self) -> &str {
        match self {
            Self::Official { url, .. } | Self::Local(url) | Self::Legacy(url) => url,
        }
    }

    pub fn verify(&self, data: &[u8]) -> Result<()> {
        if let Self::Official { bytes, digest, .. } = self {
            ensure!(
                data.len() as u64 == *bytes && sha256(data) == *digest,
                "artwork failed verification"
            );
        }
        Ok(())
    }
}

#[derive(Debug)]
pub struct PrintFace {
    pub slot: FilledCardSlot,
    pub selector: Option<String>,
    pub title: String,
    pub image: Option<PrintImage>,
}

impl PrintFace {
    fn matches(&self, slot: &FilledCardSlot) -> bool {
        match (&self.slot, slot) {
            (
                FilledCardSlot::Official {
                    face,
                    digest,
                    printing: current,
                    owners: shared,
                },
                FilledCardSlot::Official {
                    face: saved,
                    printing,
                    owners,
                    digest: expected,
                },
            ) => {
                face == saved
                    && digest == expected
                    && (printing.is_none() && owners.is_empty()
                        || printing
                            .iter()
                            .chain(owners)
                            .any(|id| current.as_ref() == Some(id) || shared.contains(id)))
            }
            (
                FilledCardSlot::Card {
                    printing, card_id, ..
                },
                FilledCardSlot::Card {
                    printing: saved,
                    card_id: id,
                    local_digest: None,
                },
            ) => printing == saved && card_id == id,
            _ => self.slot == *slot,
        }
    }
}

#[derive(Debug)]
pub(crate) struct EditionPreference {
    pub card_id: String,
    pub priority: (usize, bool),
}

#[derive(Debug)]
pub struct PrintItem {
    pub title: Title,
    pub scope: String,
    pub numbers: BTreeSet<String>,
    pub edition: String,
    pub faces: Vec<PrintFace>,
    pub groups: BTreeSet<String>,
    pub variants: bool,
    pub(crate) card_ids: BTreeSet<String>,
    pub(crate) preference: Option<EditionPreference>,
}

impl PrintItem {
    pub fn add_to(&self, file: &mut PrintFile) {
        if self.variants {
            if let Some(face) = self
                .faces
                .iter()
                .min_by_key(|face| file.slots.iter().filter(|slot| face.matches(slot)).count())
            {
                file.slots.push(face.slot.clone());
            }
        } else {
            file.slots.extend(self.faces.iter().map(|f| f.slot.clone()));
        }
    }

    pub fn label(&self) -> String {
        let numbers = self.numbers.iter().cloned().collect::<Vec<_>>().join(", ");
        if !self.edition.is_empty() {
            format!("{} · {} ({numbers})", self.title.title, self.edition)
        } else if !numbers.is_empty() {
            format!("{} ({numbers})", self.title.title)
        } else {
            self.title.title.clone()
        }
    }
}

#[derive(Debug, Default)]
pub struct PrintCatalogue {
    pub items: Vec<PrintItem>,
    remap: HashMap<String, String>,
    pub(crate) nrdb: HashMap<String, usize>,
}

fn unique<T>(mut values: impl Iterator<Item = T>) -> Option<T> {
    let first = values.next()?;
    values.next().is_none().then_some(first)
}

impl PrintCatalogue {
    pub fn resolve(&self, slot: &FilledCardSlot) -> Option<(&PrintItem, &PrintFace)> {
        unique(self.items.iter().flat_map(|item| {
            item.faces
                .iter()
                .filter(move |face| face.matches(slot))
                .map(move |face| (item, face))
        }))
    }

    pub fn images(&self, file: &PrintFile) -> Result<Vec<PrintImage>> {
        ensure!(!file.slots.is_empty(), "Add a card before printing.");
        file.slots
            .iter()
            .map(|slot| {
                self.resolve(slot)
                    .and_then(|(_, face)| face.image.clone())
                    .context(
                        "A saved image is unavailable. Remove it or select the current artwork.",
                    )
            })
            .collect()
    }

    pub fn by_number(&self, code: &str) -> Option<&PrintItem> {
        let matching = |number: &str| {
            unique(
                self.items
                    .iter()
                    .filter(|item| item.scope == "english" && item.numbers.contains(number)),
            )
        };
        if let Some(target) = self.remap.get(code) {
            return matching(target);
        }
        if let Some(index) = self.nrdb.get(code) {
            return self.items.get(*index);
        }
        matching(code)
    }

    pub(crate) fn apply_remaps(&mut self, remap: &HashMap<u32, u32>, local: bool) {
        for (from, to) in remap {
            for code in [from.to_string(), format!("{from:05}")] {
                if local
                    || (!self.nrdb.contains_key(&code)
                        && !self
                            .items
                            .iter()
                            .any(|item| item.scope == "english" && item.numbers.contains(&code)))
                {
                    self.remap.insert(code, to.to_string());
                }
            }
        }
    }

    pub fn preferred_printing(&self, candidates: &[usize]) -> Option<usize> {
        let (&first, rest) = candidates.split_first()?;
        let item = self.items.get(first)?;
        if rest.is_empty() {
            return Some(first);
        }
        let original = item.preference.as_ref()?;
        let mut best = original.priority;
        let mut choice = Some(first);
        for &index in rest {
            let other = self.items.get(index)?;
            let edition = other.preference.as_ref()?;
            if other.scope != item.scope || edition.card_id != original.card_id {
                return None;
            }
            match edition.priority.cmp(&best) {
                std::cmp::Ordering::Less => {
                    best = edition.priority;
                    choice = Some(index);
                }
                std::cmp::Ordering::Equal => choice = None,
                std::cmp::Ordering::Greater => {}
            }
        }
        choice
    }

    pub fn by_title(&self, name: &str) -> Option<&PrintItem> {
        let cards = self
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.scope == "english" && !item.card_ids.is_empty());
        let mut matches: Vec<_> = cards
            .clone()
            .filter_map(|(i, item)| (item.title.title == name).then_some(i))
            .collect();
        if matches.is_empty() {
            matches.extend(
                cards.filter_map(|(i, item)| (item.title.stripped_title == name).then_some(i)),
            );
        }
        self.items.get(self.preferred_printing(&matches)?)
    }

    pub fn legacy_choice(&self, slot: &FilledCardSlot) -> Option<&PrintFace> {
        if let FilledCardSlot::Insert { insert } = slot {
            return unique(self.items.iter().flat_map(|item| item.faces.iter().filter(move |face| {
                matches!(&face.slot, FilledCardSlot::OfficialInsert { id, .. } if crate::public_catalogue::legacy_insert(id, &item.scope) == *insert)
            })));
        }
        let FilledCardSlot::Card {
            printing,
            card_id: Some(id),
            ..
        } = slot
        else {
            return None;
        };
        let number = printing.id.to_string();
        let selector = printing.face_or_variant_specifier.map(|n| n.to_string());
        unique(
            self.items
                .iter()
                .filter(|item| {
                    item.scope == printing.print_group
                        && item.card_ids.contains(&id.0)
                        && item.numbers.contains(&number)
                })
                .flat_map(|item| &item.faces)
                .filter(|face| face.selector == selector && face.image.is_some()),
        )
    }

    pub fn from_v1(state: &ActiveState) -> Self {
        let mut catalogue = Self::default();
        catalogue.add_manifest(&state.library, Some(state));
        catalogue
    }

    pub fn overlay(&mut self, local: &MultiLibrary) {
        for item in &mut self.items {
            for face in &mut item.faces {
                if let Some(image) = local.local_images.iter().rev().find(|image| {
                    image.print_group == item.scope
                        && item.numbers.contains(&image.id.to_string())
                        && image.face_or_variant_specifier.map(|s| s.to_string()) == face.selector
                }) {
                    if let FilledCardSlot::Official { digest, .. } = &mut face.slot {
                        *digest = format!("local-{}", sha256(image.url.as_bytes()));
                    }
                    face.image = Some(PrintImage::Local(image.url.clone()));
                }
            }
        }
        self.add_manifest(local, None);
    }

    fn add_manifest(&mut self, manifest: &MultiLibrary, legacy: Option<&ActiveState>) {
        for (scope, library) in &manifest.libraries {
            for card in library.cards.values() {
                let numbers: BTreeSet<_> = card.printings.iter().map(|p| p.id).collect();
                for number in numbers {
                    let mut faces = Vec::new();
                    for printing in card.printings.iter().filter(|p| p.id == number) {
                        let selector = printing.face_or_variant_specifier;
                        let title = match (&card.alternate_face_data, selector) {
                            (AlternateFaceMetadata::Multiple(backs), Some(n)) if n >= 2 => {
                                backs.get(n - 2).unwrap_or(&card.title)
                            }
                            _ => &card.title,
                        };
                        let image = manifest
                            .local_image_url(printing)
                            .map(|url| PrintImage::Local(url.to_owned()))
                            .or_else(|| {
                                legacy.map(|state| {
                                    PrintImage::Legacy(resolve_image_url(
                                        &CardImage::CardFacePrinting(printing.clone()),
                                        manifest,
                                        &state.published,
                                    ))
                                })
                            });
                        faces.push(PrintFace {
                            slot: FilledCardSlot::Card {
                                printing: printing.clone(),
                                card_id: Some(card.id.clone()),
                                local_digest: match &image {
                                    Some(PrintImage::Local(url)) => Some(sha256(url.as_bytes())),
                                    _ => None,
                                },
                            },
                            selector: selector.map(|s| s.to_string()),
                            title: title.title.clone(),
                            image,
                        });
                    }
                    if faces.is_empty() {
                        continue;
                    }
                    self.items.push(PrintItem {
                        title: card.title.clone(),
                        scope: scope.clone(),
                        numbers: BTreeSet::from([number.to_string()]),
                        edition: String::new(),
                        faces,
                        groups: BTreeSet::new(),
                        variants: matches!(
                            card.alternate_face_data,
                            AlternateFaceMetadata::Variants(_)
                        ),
                        card_ids: BTreeSet::from([card.id.0.clone()]),
                        preference: None,
                    });
                }
            }
            if let Some(state) = legacy {
                for insert in library.inserts.values() {
                    let image = resolve_image_url(
                        &CardImage::Insert(insert.id.clone()),
                        manifest,
                        &state.published,
                    );
                    self.items.push(PrintItem {
                        title: insert.title.clone(),
                        scope: scope.clone(),
                        numbers: BTreeSet::new(),
                        edition: String::new(),
                        faces: vec![PrintFace {
                            slot: FilledCardSlot::Insert {
                                insert: insert.id.clone(),
                            },
                            selector: None,
                            title: insert.title.title.clone(),
                            image: Some(PrintImage::Legacy(image)),
                        }],
                        groups: insert.insert_groups.iter().cloned().collect(),
                        variants: false,
                        card_ids: BTreeSet::new(),
                        preference: None,
                    });
                }
            }
        }
        self.apply_remaps(&manifest.nrdb_remap, legacy.is_none());
    }
}
