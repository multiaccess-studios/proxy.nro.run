pub mod print_catalogue;
pub mod proxy_consumer;
pub mod public_catalogue;
pub mod runtime_library;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};

pub const CARD_IMAGE_URL_ROOT: &str = match option_env!("NRO_PROXY_CARD_IMAGE_URL_ROOT") {
    Some(env) => env,
    None => "https://nro-public.s3.nl-ams.scw.cloud/nro/card-printings/v2/webp",
};

pub const CARD_ASSET_CATALOG_URL: &str = match option_env!("NRO_PROXY_CARD_ASSET_CATALOG_URL") {
    Some(env) => env,
    None => "https://nro-card-assets-public-fr-par.s3.fr-par.scw.cloud/catalogs/v1/current.json",
};

pub const PROXY_CARD_INDEX_URL: &str = match option_env!("NRO_PROXY_CARD_INDEX_URL") {
    Some(value) => value,
    None => {
        "https://nro-card-assets-public-fr-par.s3.fr-par.scw.cloud/catalogs/v1/consumers/proxy/current.json"
    }
};
pub const PROXY_ASSET_BASE_URL: &str = match option_env!("NRO_PROXY_ASSET_BASE_URL") {
    Some(value) => value,
    None => "https://nro-card-assets-public-fr-par.s3.fr-par.scw.cloud",
};

#[derive(Debug, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum CardImage {
    CardFacePrinting(CardFacePrintingId),
    Insert(InsertId),
}

impl CardImage {
    #[must_use]
    pub fn image_url(&self) -> String {
        match self {
            CardImage::CardFacePrinting(image) => image.image_url(),
            CardImage::Insert(insert) => insert.image_url(),
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
pub struct CardFacePrintingId {
    pub id: u32,
    pub face_or_variant_specifier: Option<usize>,
    pub print_group: String,
}
impl CardFacePrintingId {
    #[must_use]
    pub fn image_url(&self) -> String {
        match self.face_or_variant_specifier {
            Some(face) => format!(
                "{CARD_IMAGE_URL_ROOT}/{group}/card/{id:5>0}.{face}.webp",
                group = self.print_group,
                id = self.id
            ),
            None => format!(
                "{CARD_IMAGE_URL_ROOT}/{group}/card/{id:5>0}.webp",
                group = self.print_group,
                id = self.id
            ),
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
pub struct InsertId {
    pub name: String,
    pub print_group: String,
}
impl InsertId {
    #[must_use]
    pub fn image_url(&self) -> String {
        format!(
            "{CARD_IMAGE_URL_ROOT}/{group}/insert/{name}.webp",
            group = self.print_group,
            name = self.name
        )
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Hash, Serialize, Deserialize, PartialOrd, Ord)]
pub struct CardId(pub String);

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct MultiLibrary {
    pub libraries: HashMap<String, Library>,
    pub collection_names: HashMap<String, String>,
    #[serde(default)]
    pub nrdb_remap: HashMap<u32, u32>,
    #[serde(default)]
    pub local_images: Vec<LocalImageOverride>,
}

#[derive(Debug, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct LocalImageOverride {
    pub id: u32,
    pub face_or_variant_specifier: Option<usize>,
    pub print_group: String,
    pub url: String,
}

impl MultiLibrary {
    #[must_use]
    pub fn local_image_url(&self, printing: &CardFacePrintingId) -> Option<&str> {
        self.local_images
            .iter()
            .rev()
            .find(|override_| {
                override_.id == printing.id
                    && override_.print_group == printing.print_group
                    && override_.face_or_variant_specifier == printing.face_or_variant_specifier
            })
            .map(|override_| override_.url.as_str())
    }

    pub fn merge_overlay(&mut self, overlay: MultiLibrary) {
        for (group, library) in overlay.libraries {
            match self.libraries.get_mut(&group) {
                Some(existing) => existing.merge(&library),
                None => {
                    self.libraries.insert(group, library);
                }
            }
        }
        for (group, name) in overlay.collection_names {
            self.collection_names.insert(group, name);
        }
        for (from, to) in overlay.nrdb_remap {
            self.nrdb_remap.insert(from, to);
        }
        for image in overlay.local_images {
            self.local_images.retain(|existing| {
                existing.id != image.id
                    || existing.print_group != image.print_group
                    || existing.face_or_variant_specifier != image.face_or_variant_specifier
            });
            self.local_images.push(image);
        }
    }
}

#[derive(Debug, Deserialize)]
struct PublishedAssetCatalog {
    schema: u32,
    #[serde(default)]
    face: Vec<PublishedFace>,
    #[serde(default)]
    printing: Vec<PublishedPrinting>,
    #[serde(default)]
    insert: Vec<PublishedInsert>,
}

#[derive(Debug, Deserialize)]
struct PublishedFace {
    id: String,
    #[serde(default)]
    asset: Vec<PublishedAsset>,
}

#[derive(Debug, Deserialize)]
struct PublishedAsset {
    profile: String,
    rendition: String,
    format: String,
    #[serde(default)]
    catalogs: Vec<String>,
    url: String,
}

#[derive(Debug, Deserialize)]
struct PublishedPrinting {
    #[serde(default)]
    external_printing_id: Option<String>,
    #[serde(default)]
    external_front_face_index: Option<usize>,
    #[serde(default)]
    external_back_face_index: Option<usize>,
    language: String,
    art_kind: String,
    publisher: String,
    state: String,
    front_face_id: String,
    #[serde(default)]
    back_face_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PublishedInsert {
    id: String,
    #[serde(default)]
    external_insert_id: Option<String>,
    language: String,
    state: String,
    front_face_id: String,
}

#[derive(Debug, Clone, Default, Eq, PartialEq)]
pub struct PublishedAssetIndex {
    card_faces: HashMap<CardFacePrintingId, String>,
    inserts: HashMap<InsertId, String>,
}

impl PublishedAssetIndex {
    pub fn extend(&mut self, overrides: Self) {
        self.card_faces.extend(overrides.card_faces);
        self.inserts.extend(overrides.inserts);
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.card_faces.is_empty() && self.inserts.is_empty()
    }

    #[must_use]
    pub fn card_face_count(&self) -> usize {
        self.card_faces.len()
    }

    #[must_use]
    pub fn insert_count(&self) -> usize {
        self.inserts.len()
    }

    #[must_use]
    pub fn image_url(&self, image: &CardImage) -> Option<&str> {
        match image {
            CardImage::CardFacePrinting(printing) => {
                self.card_faces.get(printing).map(String::as_str)
            }
            CardImage::Insert(insert) => self.inserts.get(insert).map(String::as_str),
        }
    }
}

pub fn published_asset_index(
    catalog_json: &str,
    library: &MultiLibrary,
) -> anyhow::Result<PublishedAssetIndex> {
    let catalog: PublishedAssetCatalog = serde_json::from_str(catalog_json)?;
    anyhow::ensure!(catalog.schema == 1, "unsupported card asset catalog schema");

    let mut face_urls = BTreeMap::new();
    for face in catalog.face {
        let urls: BTreeSet<_> = face
            .asset
            .into_iter()
            .filter(|asset| {
                asset.profile == "proxy-square-v1"
                    && asset.rendition == "full"
                    && asset.format == "webp"
                    && asset.catalogs.iter().any(|catalog| catalog == "proxy")
            })
            .map(|asset| asset.url)
            .collect();
        anyhow::ensure!(
            urls.len() <= 1,
            "published face `{}` has conflicting proxy WebPs",
            face.id
        );
        if let Some(url) = urls.into_iter().next() {
            anyhow::ensure!(
                url.starts_with("https://"),
                "published face `{}` has a non-HTTPS URL",
                face.id
            );
            anyhow::ensure!(
                face_urls.insert(face.id.clone(), url).is_none(),
                "card asset catalog repeats face `{}`",
                face.id
            );
        }
    }

    let mut card_faces = BTreeMap::new();
    for printing in catalog.printing {
        if printing.publisher != "nsg"
            || printing.art_kind != "official"
            || printing.state != "released"
        {
            continue;
        }
        let Some(external_id) = printing.external_printing_id else {
            continue;
        };
        let printing_id: u32 = external_id.parse().map_err(|_| {
            anyhow::anyhow!("published NSG printing ID `{external_id}` is not numeric")
        })?;
        let Some(print_group) = print_group_for_language(&printing.language) else {
            continue;
        };
        for (face_id, face_or_variant_specifier) in [
            (
                Some(printing.front_face_id.as_str()),
                printing.external_front_face_index,
            ),
            (
                printing.back_face_id.as_deref(),
                printing.external_back_face_index,
            ),
        ] {
            let Some(face_id) = face_id else {
                continue;
            };
            let Some(url) = face_urls.get(face_id) else {
                continue;
            };
            let id = CardFacePrintingId {
                id: printing_id,
                face_or_variant_specifier,
                print_group: print_group.to_owned(),
            };
            let known = library
                .libraries
                .get(print_group)
                .is_some_and(|library| library.faces.contains_key(&id));
            if !known {
                continue;
            }
            if let Some(existing) = card_faces.insert(id.clone(), url.clone()) {
                anyhow::ensure!(
                    existing == *url,
                    "card asset catalog maps printing {printing_id} to conflicting URLs"
                );
            }
        }
    }

    let mut inserts = BTreeMap::new();
    for insert in catalog.insert {
        if insert.state != "released" {
            continue;
        }
        let Some(print_group) = print_group_for_language(&insert.language) else {
            continue;
        };
        let Some(name) = published_insert_name(&insert) else {
            continue;
        };
        let Some(url) = face_urls.get(&insert.front_face_id) else {
            continue;
        };
        let id = InsertId {
            name: name.to_owned(),
            print_group: print_group.to_owned(),
        };
        let known = library
            .libraries
            .get(print_group)
            .is_some_and(|library| library.inserts.contains_key(&id));
        if !known {
            continue;
        }
        if let Some(existing) = inserts.insert(id, url.clone()) {
            anyhow::ensure!(
                existing == *url,
                "card asset catalog maps insert `{name}` to conflicting URLs"
            );
        }
    }

    Ok(PublishedAssetIndex {
        card_faces: card_faces.into_iter().collect(),
        inserts: inserts.into_iter().collect(),
    })
}

fn published_insert_name(insert: &PublishedInsert) -> Option<&str> {
    let name = insert
        .external_insert_id
        .as_deref()
        .or_else(|| insert.id.rsplit(':').next())?;
    Some(match name {
        "corp_turn_steps" => "turn_structure_corp",
        "runner_turn_steps" => "turn_structure_runner",
        name => name,
    })
}

fn print_group_for_language(language: &str) -> Option<&'static str> {
    match language {
        "en" => Some("english"),
        "es" => Some("spanish"),
        "fr" => Some("french"),
        "de" => Some("german"),
        "it" => Some("italian"),
        "ja" => Some("japanese"),
        "ko" => Some("korean"),
        _ => None,
    }
}

#[derive(Debug, Clone, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Library {
    pub cards: HashMap<CardId, CardMetadata>,
    pub faces: HashMap<CardFacePrintingId, PrintingMetadata>,
    pub inserts: HashMap<InsertId, InsertMetadata>,
}
impl Library {
    #[must_use]
    pub fn try_get_card(&self, id: &CardId) -> Option<&CardMetadata> {
        self.cards.get(id)
    }
    #[must_use]
    pub fn get_card(&self, id: &CardId) -> &CardMetadata {
        &self.cards[id]
    }
    #[must_use]
    pub fn get_face_card(&self, id: &CardFacePrintingId) -> &CardMetadata {
        let card = &self.faces[id].card_id;
        &self.cards[card]
    }
    #[must_use]
    pub fn try_get_face_card(&self, id: &CardFacePrintingId) -> Option<&CardMetadata> {
        let card_id = self.faces.get(id).map(|printing| &printing.card_id)?;
        self.cards.get(card_id)
    }
    #[must_use]
    pub fn get_insert(&self, id: &InsertId) -> &InsertMetadata {
        &self.inserts[id]
    }
    pub fn merge(&mut self, other: &Library) {
        for (card, meta) in &other.cards {
            self.cards
                .entry(card.clone())
                .or_insert_with(|| CardMetadata {
                    title: meta.title.clone(),
                    alternate_face_data: meta.alternate_face_data.clone(),
                    id: meta.id.clone(),
                    printings: BTreeSet::new(),
                })
                .printings
                .extend(meta.printings.iter().cloned());
        }
        for (face, card) in &other.faces {
            if !self.faces.contains_key(face) {
                self.faces.insert(face.clone(), card.clone());
            }
        }
        for (insert, meta) in &other.inserts {
            if !self.inserts.contains_key(insert) {
                self.inserts.insert(insert.clone(), meta.clone());
            }
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct PrintingMetadata {
    pub id: CardFacePrintingId,
    pub card_id: CardId,
    pub printing_name: String,
}

#[derive(Debug, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct InsertMetadata {
    pub title: Title,
    pub id: InsertId,
    pub insert_groups: HashSet<String>,
}

#[derive(Debug, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct CardMetadata {
    /// The title of the card, as supplied by its card data in NRDB
    pub title: Title,
    /// The other faces the card has, as supplied by its card data in NRDB or
    /// its printing data.
    pub alternate_face_data: AlternateFaceMetadata,
    /// The ID of the card in NRDB
    pub id: CardId,
    /// The ID of the cards printings in NRDB
    pub printings: BTreeSet<CardFacePrintingId>,
}

#[derive(Debug, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum AlternateFaceMetadata {
    /// The card has only a single face with no variants.
    Single,
    /// The card has multiple faces, each with their own titles.
    Multiple(Vec<Title>),
    /// The card has only one face, but that face has multiple variant forms
    /// such as matryoshka.
    Variants(usize),
}

#[derive(Debug, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct Title {
    /// The title of the card, possibly containing non-ASCII characters.
    pub title: String,
    /// The title of the card, reduced to ASCII characters.
    pub stripped_title: String,
}

#[derive(Debug, Clone, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub enum FilledCardSlot {
    Official {
        printing: Option<String>,
        #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
        owners: BTreeSet<String>,
        face: String,
        digest: String,
    },
    OfficialInsert {
        id: String,
        face: String,
        digest: String,
    },
    Card {
        printing: CardFacePrintingId,
        #[serde(default)]
        card_id: Option<CardId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local_digest: Option<String>,
    },
    Insert {
        insert: InsertId,
    },
}

#[derive(Debug, Default, Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct PrintFile {
    pub slots: Vec<FilledCardSlot>,
}

pub const MANIFEST: &str = include_str!("manifest.ron");
pub static MULTI_LIBRARY: std::sync::LazyLock<MultiLibrary> = std::sync::LazyLock::new(manifest);
#[derive(Debug, Clone)]
pub struct ActiveState {
    pub library: MultiLibrary,
    pub published: PublishedAssetIndex,
}

pub fn use_v1() -> bool {
    option_env!("NRO_PROXY_USE_V1") == Some("1")
}

fn resolve_image_url(
    image: &CardImage,
    library: &MultiLibrary,
    published: &PublishedAssetIndex,
) -> String {
    if let CardImage::CardFacePrinting(printing) = image
        && let Some(url) = library.local_image_url(printing)
    {
        return url.to_owned();
    }
    published
        .image_url(image)
        .map(str::to_owned)
        .unwrap_or_else(|| image.image_url())
}

#[allow(clippy::missing_panics_doc)]
#[must_use]
pub fn manifest() -> MultiLibrary {
    ron::de::from_str(MANIFEST).expect("Failed to parse manifest")
}

const IN_TO_MM: f32 = 25.4;
const PT_TO_IN: f32 = 1.0 / 72.0;
const PT_TO_MM: f32 = PT_TO_IN * IN_TO_MM;
const A4_WIDTH: f32 = 210.0;
const A4_HEIGHT: f32 = 297.0;
const US_LETTER_WIDTH: f32 = 8.5 * IN_TO_MM;
const US_LETTER_HEIGHT: f32 = 11.0 * IN_TO_MM;

#[derive(Debug, Copy, Default, Clone, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum PrintSize {
    #[default]
    A4,
    UsLetter,
}
impl PrintSize {
    const fn size(self) -> (f32, f32) {
        match self {
            PrintSize::A4 => (A4_WIDTH, A4_HEIGHT),
            PrintSize::UsLetter => (US_LETTER_WIDTH, US_LETTER_HEIGHT),
        }
    }
}
impl std::fmt::Display for PrintSize {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PrintSize::A4 => "A4".fmt(f),
            PrintSize::UsLetter => "US Letter".fmt(f),
        }
    }
}

#[derive(Debug, Copy, Default, Clone, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum CutIndicator {
    #[default]
    Lines,
    Marks,
    None,
}
impl std::fmt::Display for CutIndicator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CutIndicator::Lines => "Lines".fmt(f),
            CutIndicator::Marks => "Marks".fmt(f),
            CutIndicator::None => "None".fmt(f),
        }
    }
}

#[derive(Debug, Copy, Default, Clone, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub enum BleedMode {
    #[default]
    None,
    Narrow,
    Medium,
    Wide,
}
impl BleedMode {
    #[must_use]
    pub const fn bleed(self) -> f32 {
        match self {
            BleedMode::None => 0.0,
            BleedMode::Narrow => 2.0,
            BleedMode::Medium => 4.0,
            BleedMode::Wide => 6.0,
        }
    }
}
impl std::fmt::Display for BleedMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BleedMode::None => "None".fmt(f),
            BleedMode::Narrow => "Narrow".fmt(f),
            BleedMode::Medium => "Medium".fmt(f),
            BleedMode::Wide => "Wide".fmt(f),
        }
    }
}

const TRUE_CARD_WIDTH: f32 = 2.5 * IN_TO_MM;
const TRUE_CARD_HEIGHT: f32 = 3.5 * IN_TO_MM;
const CARD_WIDTH: f32 = TRUE_CARD_WIDTH * 0.98;
const CARD_HEIGHT: f32 = TRUE_CARD_HEIGHT * 0.98;

#[derive(Debug, Copy, Default, Clone, Eq, Hash, PartialEq, Serialize, Deserialize)]
pub struct PrintConfig {
    pub print_size: PrintSize,
    pub cut_indicator: CutIndicator,
    pub bleed_mode: BleedMode,
}
impl PrintConfig {
    #[must_use]
    pub const fn paper(&self) -> (f32, f32) {
        self.print_size.size()
    }

    #[must_use]
    const fn precalc(self) -> ((f32, f32), (f32, f32), f32) {
        let (paper_width, paper_height) = self.paper();
        let postscale_width = CARD_WIDTH - self.bleed_mode.bleed();
        let true_scale = postscale_width / TRUE_CARD_WIDTH;
        let scale = postscale_width / CARD_WIDTH;
        let postcale_height = CARD_HEIGHT * scale;
        let scale_horizontal_offset = (CARD_WIDTH - postscale_width) / 2.0;
        let scale_vertical_offset = (CARD_HEIGHT - postcale_height) / 2.0;
        let global_horizontal_offset = (paper_width - (CARD_WIDTH * 3.0)) / 2.0;
        let global_vertical_offset = (paper_height - (CARD_HEIGHT * 3.0)) / 2.0;
        (
            (scale_horizontal_offset, global_horizontal_offset),
            (scale_vertical_offset, global_vertical_offset),
            true_scale,
        )
    }

    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn slot(&self, n: usize) -> (f32, f32, f32) {
        let (
            (scale_horizontal_offset, global_horizontal_offset),
            (scale_vertical_offset, global_vertical_offset),
            scale,
        ) = self.precalc();

        let card_horizontal_offset = ((n % 3) as f32) * CARD_WIDTH;
        let card_vertical_offset = ((2 - (n / 3)) as f32) * CARD_HEIGHT;

        (
            card_horizontal_offset + global_horizontal_offset + scale_horizontal_offset,
            card_vertical_offset + global_vertical_offset + scale_vertical_offset,
            scale,
        )
    }

    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn marks(&self) -> Vec<(f32, f32, f32, f32)> {
        match self.cut_indicator {
            CutIndicator::Lines => {
                let ((_, global_horizontal_offset), (_, global_vertical_offset), _) =
                    self.precalc();
                vec![
                    (
                        global_horizontal_offset - (0.5 * PT_TO_MM),
                        global_horizontal_offset + (0.5 * PT_TO_MM),
                        global_vertical_offset - (0.25 * IN_TO_MM),
                        global_vertical_offset + (CARD_HEIGHT * 3.0) + (0.25 * IN_TO_MM),
                    ),
                    (
                        global_horizontal_offset - (0.5 * PT_TO_MM) + CARD_WIDTH,
                        global_horizontal_offset + (0.5 * PT_TO_MM) + CARD_WIDTH,
                        global_vertical_offset - (0.25 * IN_TO_MM),
                        global_vertical_offset + (CARD_HEIGHT * 3.0) + (0.25 * IN_TO_MM),
                    ),
                    (
                        global_horizontal_offset - (0.5 * PT_TO_MM) + (CARD_WIDTH * 2.0),
                        global_horizontal_offset + (0.5 * PT_TO_MM) + (CARD_WIDTH * 2.0),
                        global_vertical_offset - (0.25 * IN_TO_MM),
                        global_vertical_offset + (CARD_HEIGHT * 3.0) + (0.25 * IN_TO_MM),
                    ),
                    (
                        global_horizontal_offset - (0.5 * PT_TO_MM) + (CARD_WIDTH * 3.0),
                        global_horizontal_offset + (0.5 * PT_TO_MM) + (CARD_WIDTH * 3.0),
                        global_vertical_offset - (0.25 * IN_TO_MM),
                        global_vertical_offset + (CARD_HEIGHT * 3.0) + (0.25 * IN_TO_MM),
                    ),
                    (
                        global_horizontal_offset - (0.25 * IN_TO_MM),
                        global_horizontal_offset + (CARD_WIDTH * 3.0) + (0.25 * IN_TO_MM),
                        global_vertical_offset - (0.5 * PT_TO_MM),
                        global_vertical_offset + (0.5 * PT_TO_MM),
                    ),
                    (
                        global_horizontal_offset - (0.25 * IN_TO_MM),
                        global_horizontal_offset + (CARD_WIDTH * 3.0) + (0.25 * IN_TO_MM),
                        global_vertical_offset - (0.5 * PT_TO_MM) + CARD_HEIGHT,
                        global_vertical_offset + (0.5 * PT_TO_MM) + CARD_HEIGHT,
                    ),
                    (
                        global_horizontal_offset - (0.25 * IN_TO_MM),
                        global_horizontal_offset + (CARD_WIDTH * 3.0) + (0.25 * IN_TO_MM),
                        global_vertical_offset - (0.5 * PT_TO_MM) + (2.0 * CARD_HEIGHT),
                        global_vertical_offset + (0.5 * PT_TO_MM) + (2.0 * CARD_HEIGHT),
                    ),
                    (
                        global_horizontal_offset - (0.25 * IN_TO_MM),
                        global_horizontal_offset + (CARD_WIDTH * 3.0) + (0.25 * IN_TO_MM),
                        global_vertical_offset - (0.5 * PT_TO_MM) + (3.0 * CARD_HEIGHT),
                        global_vertical_offset + (0.5 * PT_TO_MM) + (3.0 * CARD_HEIGHT),
                    ),
                ]
            }
            CutIndicator::Marks => {
                let mut marks = Vec::with_capacity(32);
                let ((_, global_horizontal_offset), (_, global_vertical_offset), _) =
                    self.precalc();
                for x in 0..=3 {
                    for y in 0..=3 {
                        marks.push((
                            global_horizontal_offset + (x as f32 * CARD_WIDTH) - (0.125 * IN_TO_MM),
                            global_horizontal_offset + (x as f32 * CARD_WIDTH) + (0.125 * IN_TO_MM),
                            global_vertical_offset + (y as f32 * CARD_HEIGHT) - (0.5 * PT_TO_MM),
                            global_vertical_offset + (y as f32 * CARD_HEIGHT) + (0.5 * PT_TO_MM),
                        ));
                        marks.push((
                            global_horizontal_offset + (x as f32 * CARD_WIDTH) - (0.5 * PT_TO_MM),
                            global_horizontal_offset + (x as f32 * CARD_WIDTH) + (0.5 * PT_TO_MM),
                            global_vertical_offset + (y as f32 * CARD_HEIGHT) - (0.125 * IN_TO_MM),
                            global_vertical_offset + (y as f32 * CARD_HEIGHT) + (0.125 * IN_TO_MM),
                        ));
                    }
                }
                marks
            }
            CutIndicator::None => vec![],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONDUIT_URL: &str = "https://assets.example.test/conduit.webp";
    const CORP_TURN_STEPS_URL: &str = "https://assets.example.test/corp-turn-steps.webp";

    fn published_catalog() -> String {
        format!(
            r#"{{
  "schema": 1,
  "revision": "test",
  "face": [
    {{
      "id": "nsg:system_gateway:30024:conduit:front",
      "asset": [
        {{
          "profile": "proxy-square-v1",
          "rendition": "full",
          "format": "png",
          "catalogs": ["proxy"],
          "url": "https://assets.example.test/conduit.png"
        }},
        {{
          "profile": "proxy-square-v1",
          "rendition": "full",
          "format": "webp",
          "catalogs": ["proxy"],
          "url": "{CONDUIT_URL}"
        }},
        {{
          "profile": "nro-rounded-v1",
          "rendition": "thumbnail",
          "format": "webp",
          "catalogs": ["nro"],
          "url": "https://assets.example.test/conduit-thumb.webp"
        }}
      ]
    }},
    {{
      "id": "nsg:insert:corp_turn_steps:front",
      "asset": [{{
        "profile": "proxy-square-v1",
        "rendition": "full",
        "format": "webp",
        "catalogs": ["proxy"],
        "url": "{CORP_TURN_STEPS_URL}"
      }}]
    }}
  ],
  "printing": [{{
    "id": "nsg:system_gateway:30024:conduit",
    "external_printing_id": "30024",
    "language": "en",
    "art_kind": "official",
    "publisher": "nsg",
    "state": "released",
    "front_face_id": "nsg:system_gateway:30024:conduit:front"
  }}],
  "insert": [{{
    "id": "nsg:corp_turn_steps",
    "title": "Corp Turn Steps",
    "language": "en",
    "state": "released",
    "front_face_id": "nsg:insert:corp_turn_steps:front"
  }}]
}}"#
        )
    }

    #[test]
    fn public_catalog_maps_cards_and_inserts_to_proxy_webps() {
        let library = manifest();
        let published =
            published_asset_index(&published_catalog(), &library).expect("published assets");
        assert_eq!(published.card_face_count(), 1);
        assert_eq!(published.insert_count(), 1);
        assert_eq!(
            published.image_url(&CardImage::CardFacePrinting(CardFacePrintingId {
                id: 30024,
                face_or_variant_specifier: None,
                print_group: "english".to_string(),
            })),
            Some(CONDUIT_URL)
        );
        assert_eq!(
            published.image_url(&CardImage::Insert(InsertId {
                name: "turn_structure_corp".to_string(),
                print_group: "english".to_string(),
            })),
            Some(CORP_TURN_STEPS_URL)
        );
    }

    #[test]
    fn actual_local_images_take_precedence_over_published_assets() {
        let mut library = manifest();
        let published =
            published_asset_index(&published_catalog(), &library).expect("published assets");
        let existing = LocalImageOverride {
            id: 30024,
            face_or_variant_specifier: None,
            print_group: "english".to_string(),
            url: CONDUIT_URL.to_string(),
        };
        library.local_images.push(existing.clone());
        let local_url = "/local-assets/conduit.webp";
        library.merge_overlay(MultiLibrary {
            libraries: HashMap::new(),
            collection_names: HashMap::new(),
            nrdb_remap: HashMap::new(),
            local_images: vec![LocalImageOverride {
                url: local_url.to_string(),
                ..existing
            }],
        });

        let conduit = CardFacePrintingId {
            id: 30024,
            face_or_variant_specifier: None,
            print_group: "english".to_string(),
        };
        assert_eq!(library.local_image_url(&conduit), Some(local_url));
        assert_eq!(
            resolve_image_url(
                &CardImage::CardFacePrinting(conduit.clone()),
                &library,
                &published
            ),
            local_url
        );
        assert_eq!(
            library
                .local_images
                .iter()
                .filter(|image| image.id == 30024 && image.print_group == "english")
                .count(),
            1
        );
    }
}
