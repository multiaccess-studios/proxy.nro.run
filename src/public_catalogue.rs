use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use serde::Deserialize;

use crate::{
    CardId, FilledCardSlot, InsertId, MultiLibrary,
    print_catalogue::{EditionPreference, PrintCatalogue, PrintFace, PrintImage, PrintItem},
    proxy_consumer::{is_sha256, sha256, validate_public_base_url, validate_webp},
    runtime_library::title,
};

#[derive(Deserialize)]
struct Descriptor {
    schema: u32,
    sha256: String,
    bytes: usize,
    url: String,
}

#[derive(Deserialize)]
struct Discovery {
    schema: u32,
    visibility: String,
    catalogues: BTreeMap<String, Descriptor>,
}

pub struct Official {
    base: String,
    descriptor: Descriptor,
}

impl Official {
    pub fn from_head(bytes: &[u8], base: &str) -> Result<Self> {
        let mut head: Discovery = serde_json::from_slice(bytes)?;
        let descriptor = head
            .catalogues
            .remove("official")
            .context("missing official catalogue")?;
        ensure!(
            head.schema == 2
                && head.visibility == "public"
                && descriptor.schema == 2
                && is_sha256(&descriptor.sha256)
                && descriptor.bytes > 0
                && descriptor.bytes <= 16 * 1024 * 1024
                && descriptor.url == format!("official/{}.json", descriptor.sha256),
            "invalid public catalogue descriptor"
        );
        Ok(Self {
            descriptor,
            base: validate_public_base_url(base)?,
        })
    }

    pub fn url(&self) -> String {
        format!("{}/catalogs/v2/{}", self.base, self.descriptor.url)
    }

    pub fn load(&self, bytes: &[u8], bundled: &MultiLibrary) -> Result<PrintCatalogue> {
        ensure!(
            bytes.len() == self.descriptor.bytes && sha256(bytes) == self.descriptor.sha256,
            "official catalogue failed integrity check"
        );
        let doc: Document = serde_json::from_slice(bytes)?;
        ensure!(
            doc.schema == 2 && doc.category == "official" && doc.visibility == "public",
            "expected the official public catalogue"
        );
        doc.data.build(&self.base, bundled)
    }
}

#[derive(Deserialize)]
struct Document {
    schema: u32,
    category: String,
    visibility: String,
    data: Catalogue,
}

#[derive(Deserialize)]
struct Catalogue {
    aliases: Vec<Alias>,
    #[serde(default)]
    faces: BTreeMap<String, Vec<Rendition>>,
    #[serde(default)]
    printings: BTreeMap<String, Printing>,
    #[serde(default)]
    inserts: BTreeMap<String, Insert>,
}

#[derive(Deserialize)]
struct Alias {
    source: String,
    scope: String,
    value: String,
    selector: Option<String>,
    target: String,
    target_kind: String,
}

#[derive(Deserialize)]
struct CardSet {
    id: String,
}

#[derive(Deserialize)]
struct Printing {
    id: String,
    card_name_id: String,
    title: String,
    print_group: String,
    printing_name: String,
    language: String,
    publisher: String,
    card_id: String,
    set: Option<CardSet>,
    faces: Vec<Face>,
}

impl Printing {
    fn edition_priority(&self) -> (usize, bool) {
        const SET_ORDER: &[&str] = &[
            "nsg:downfall",
            "nsg:uprising",
            "nsg:system_gateway",
            "nsg:midnight_sun",
            "nsg:parhelion",
            "nsg:the_automata_initiative",
            "nsg:rebellion_without_rehearsal",
            "nsg:elevation",
            "nsg:vantage_point",
            "nsg:ante_up",
        ];
        let set = self
            .set
            .as_ref()
            .and_then(|set| SET_ORDER.iter().position(|&id| id == set.id));
        let preferred = matches!(
            self.id.as_str(),
            "nsg:system_gateway:30030:sure_gamble" | "nsg:system_gateway:30075:hedge_fund"
        );
        (set.unwrap_or(SET_ORDER.len()), !preferred)
    }
}

#[derive(Deserialize)]
struct Insert {
    id: String,
    title: String,
    groups: Vec<String>,
    language: String,
    faces: Vec<Face>,
}

#[derive(Deserialize)]
struct Face {
    id: String,
    role: String,
    title: Option<String>,
}

#[derive(Deserialize)]
struct Rendition {
    corners: String,
    profile: String,
    version: u32,
    purpose: String,
    rotation_clockwise: u16,
    format: String,
    media_type: String,
    width: u32,
    height: u32,
    bytes: u64,
    sha256: String,
    delivery: Delivery,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delivery {
    url: String,
}

pub(crate) fn legacy_insert(id: &str, scope: &str) -> InsertId {
    let name = match id {
        "nsg:corp_turn_steps" => "turn_structure_corp",
        "nsg:runner_turn_steps" => "turn_structure_runner",
        "nsg:corp_basic_actions" => "corp_basic_actions",
        "nsg:runner_basic_actions" => "runner_basic_actions",
        "nsg:mark_hq" => "mark_hq",
        "nsg:mark_rnd" => "mark_rnd",
        "nsg:mark_archives" => "mark_archives",
        "nsg:bad_publicity_fund" => "bad_publicity_fund",
        "nsg:tag_tracking_area" => "tag_tracking_area",
        other => other,
    };
    InsertId {
        name: name.into(),
        print_group: scope.into(),
    }
}

type Number<'a> = (&'a String, &'a String);
type Selectors<'a> = BTreeMap<(Number<'a>, &'a String), &'a Option<String>>;

fn present(s: &str) -> bool {
    !s.trim().is_empty() && !s.chars().any(char::is_control)
}

impl Rendition {
    fn image(&self) -> PrintImage {
        PrintImage::Official {
            url: self.delivery.url.clone(),
            bytes: self.bytes,
            digest: self.sha256.clone(),
        }
    }
}

impl Catalogue {
    fn image(&self, face: &str, base: &str) -> Result<&Rendition> {
        let mut candidates = self
            .faces
            .get(face)
            .context("missing face")?
            .iter()
            .filter(|r| {
                r.profile == "card-square"
                    && r.version == 1
                    && r.purpose == "full"
                    && r.rotation_clockwise == 0
                    && r.format == "webp"
            });
        let r = candidates.next().context("missing printable image")?;
        ensure!(candidates.next().is_none(), "multiple printable images");
        ensure!(r.corners == "square", "unexpected printable image corners");
        validate_webp(
            base,
            &r.delivery.url,
            &r.sha256,
            r.bytes,
            r.width,
            r.height,
            &r.media_type,
        )?;
        Ok(r)
    }

    fn build(&self, base: &str, bundled: &MultiLibrary) -> Result<PrintCatalogue> {
        let mut catalogue = PrintCatalogue::default();
        let mut numbers = BTreeMap::<_, BTreeSet<_>>::new();
        let mut selectors = BTreeMap::new();
        let mut upstream = BTreeMap::new();
        let mut nrdb = BTreeMap::<_, BTreeSet<_>>::new();
        let mut named = BTreeMap::new();
        for a in &self.aliases {
            let key = (&a.scope, &a.value);
            ensure!(
                present(&a.scope) && present(&a.value) && present(&a.target),
                "empty alias"
            );
            match a.source.as_str() {
                "legacy-printing" | "nrdb-printing" => {
                    let p = self
                        .printings
                        .get(&a.target)
                        .context("unknown printing alias")?;
                    ensure!(
                        a.target == p.id && a.target_kind == "printing" && a.selector.is_none(),
                        "invalid printing alias"
                    );
                    if a.source == "legacy-printing" {
                        ensure!(a.scope == p.print_group, "wrong print group");
                        numbers.entry(key).or_default().insert(&p.id);
                    } else {
                        ensure!(a.scope == p.language, "wrong NRDB language");
                        nrdb.entry(key).or_default().insert(&p.id);
                    }
                }
                "proxy-face" => {
                    ensure!(
                        a.target_kind == "face"
                            && a.selector
                                .as_ref()
                                .is_none_or(|s| s.bytes().all(|b| b.is_ascii_digit())
                                    && s.bytes().any(|b| b != b'0')),
                        "invalid printable face alias"
                    );
                    let old = selectors.insert((key, &a.target), &a.selector);
                    ensure!(
                        old.is_none_or(|v| v == &a.selector),
                        "conflicting face selectors"
                    );
                }
                "nrdb-card" => {
                    ensure!(
                        a.target_kind == "card_name"
                            && a.scope == "global"
                            && a.selector.is_none()
                            && upstream
                                .insert(&a.value, &a.target)
                                .is_none_or(|id| id == &a.target),
                        "conflicting upstream card identity"
                    );
                }
                _ => {}
            }
        }
        let mut families = BTreeMap::<_, BTreeSet<_>>::new();
        for ((scope, number), ids) in numbers {
            families.entry(ids).or_default().insert((scope, number));
        }
        let mut referenced = BTreeSet::new();
        for ids in families.keys() {
            ensure!(
                ids.iter().all(|id| referenced.insert(*id)),
                "overlapping legacy printing groups"
            );
        }
        ensure!(
            referenced.len() == self.printings.len(),
            "missing legacy printing alias"
        );
        let mut nrdb_codes = BTreeMap::<_, Vec<_>>::new();
        for ((language, code), targets) in nrdb {
            if language == "en" {
                nrdb_codes.entry(targets).or_default().push(code);
            }
        }
        let mut upstream_ids = BTreeMap::<_, Vec<_>>::new();
        for (value, name) in upstream {
            upstream_ids.entry(name).or_default().push(value);
        }
        for (ids, aliases) in families {
            let mut item = self.item(&ids, &aliases, &selectors, base)?;
            for id in &ids {
                let p = &self.printings[*id];
                for face in &p.faces {
                    for key in &aliases {
                        selectors.remove(&(*key, &face.id));
                    }
                }
                ensure!(
                    named
                        .insert(&p.card_id, &p.card_name_id)
                        .is_none_or(|old| old == &p.card_name_id),
                    "inconsistent named identity"
                );
                item.card_ids.insert(p.card_id.clone());
                item.card_ids.insert(p.card_name_id.clone());
                if let Some(values) = upstream_ids.get(&p.card_name_id) {
                    item.card_ids
                        .extend(values.iter().map(|value| (*value).clone()));
                }
            }
            if let Some(group) = bundled.libraries.get(&item.scope) {
                for id in &item.card_ids {
                    if let Some(card) = group.cards.get(&CardId(id.clone()))
                        && card.title.title == item.title.title
                    {
                        item.title
                            .stripped_title
                            .clone_from(&card.title.stripped_title);
                        break;
                    }
                }
            }
            if let Some(codes) = nrdb_codes.remove(&ids) {
                for code in codes {
                    catalogue
                        .nrdb
                        .insert(code.to_owned(), catalogue.items.len());
                }
            }
            catalogue.items.push(item);
        }
        ensure!(nrdb_codes.is_empty(), "conflicting NRDB printing group");
        ensure!(selectors.is_empty(), "unreferenced printable face alias");
        for (key, insert) in &self.inserts {
            insert
                .language
                .parse::<unic_langid::LanguageIdentifier>()
                .context("invalid insert language")?;
            let Some(scope) = crate::print_group_for_language(&insert.language) else {
                continue;
            };
            ensure!(
                key == &insert.id
                    && present(key)
                    && present(&insert.title)
                    && matches!(insert.faces.len(), 1 | 2)
                    && insert.faces[0].role == "front"
                    && insert
                        .faces
                        .get(1)
                        .is_none_or(|f| f.role == "back" && f.id != insert.faces[0].id),
                "invalid insert"
            );
            let mut faces = Vec::new();
            for face in &insert.faces {
                ensure!(present(&face.id), "invalid insert face");
                let image = self.image(&face.id, base)?;
                faces.push(PrintFace {
                    slot: FilledCardSlot::OfficialInsert {
                        id: key.clone(),
                        face: face.id.clone(),
                        digest: image.sha256.clone(),
                    },
                    selector: None,
                    title: insert.title.clone(),
                    image: Some(image.image()),
                });
            }
            let old = legacy_insert(key, scope);
            let known = bundled
                .libraries
                .get(scope)
                .and_then(|lib| lib.inserts.get(&old));
            let mut label = title(&insert.title);
            if let Some(meta) = known {
                label.stripped_title.clone_from(&meta.title.stripped_title);
            }
            let groups = insert
                .groups
                .iter()
                .map(|group| match group.as_str() {
                    "turn-steps" => "Turn Structure".to_owned(),
                    "mark-cards" => "Mark Cards".to_owned(),
                    "basic-actions" => "Basic Actions".to_owned(),
                    _ => group.clone(),
                })
                .collect();
            catalogue.items.push(PrintItem {
                title: label,
                scope: scope.to_owned(),
                edition: String::new(),
                numbers: BTreeSet::new(),
                groups,
                variants: false,
                faces,
                card_ids: BTreeSet::new(),
                preference: None,
            });
        }
        catalogue.apply_remaps(&bundled.nrdb_remap, false);
        Ok(catalogue)
    }

    fn item(
        &self,
        ids: &BTreeSet<&String>,
        aliases: &BTreeSet<Number>,
        selectors: &Selectors,
        base: &str,
    ) -> Result<PrintItem> {
        let first = &self.printings[*ids.first().context("empty printing group")?];
        let mut faces = BTreeMap::<Option<String>, PrintFace>::new();
        let priority = first.edition_priority();
        let mut same_edition = true;
        for id in ids {
            let p = &self.printings[*id];
            same_edition &= p.card_id == first.card_id && p.edition_priority() == priority;
            ensure!(
                p.id == **id
                    && p.publisher == "nsg"
                    && present(&p.card_name_id)
                    && present(&p.card_id)
                    && present(&p.title)
                    && present(&p.printing_name)
                    && p.language
                        .parse::<unic_langid::LanguageIdentifier>()
                        .is_ok()
                    && matches!(p.faces.len(), 1 | 2)
                    && p.faces[0].role == "front"
                    && p.faces
                        .get(1)
                        .is_none_or(|f| f.role == "back" && f.id != p.faces[0].id)
                    && p.card_name_id == first.card_name_id
                    && p.title == first.title
                    && p.language == first.language
                    && p.print_group == first.print_group
                    && p.printing_name == first.printing_name
                    && p.faces.len() == first.faces.len()
                    && (p.faces.len() == 1 || p.faces[0].id == first.faces[0].id),
                "invalid official printing group"
            );
            for f in &p.faces {
                let name = f.title.as_ref().context("missing face title")?;
                ensure!(present(name) && present(&f.id), "invalid printed face");
                let mut bindings = aliases.iter().map(|key| {
                    selectors
                        .get(&(*key, &f.id))
                        .copied()
                        .context("missing face alias")
                });
                let selector = bindings.next().context("missing printing alias")??;
                for binding in bindings {
                    ensure!(binding? == selector, "inconsistent historical selector");
                }
                ensure!(
                    selector.is_some() || (p.faces.len() == 1 && ids.len() == 1),
                    "missing face selector"
                );
                if let Some(shared) = faces.get_mut(selector) {
                    let FilledCardSlot::Official {
                        printing,
                        owners,
                        face,
                        ..
                    } = &mut shared.slot
                    else {
                        unreachable!()
                    };
                    ensure!(
                        *face == f.id && shared.title == *name && f.role == "front",
                        "conflicting printable selector"
                    );
                    owners.extend(printing.take());
                    owners.insert(p.id.clone());
                } else {
                    let image = self.image(&f.id, base)?;
                    faces.insert(
                        selector.clone(),
                        PrintFace {
                            slot: FilledCardSlot::Official {
                                printing: Some(p.id.clone()),
                                owners: BTreeSet::new(),
                                face: f.id.clone(),
                                digest: image.sha256.clone(),
                            },
                            selector: selector.clone(),
                            title: name.clone(),
                            image: Some(image.image()),
                        },
                    );
                }
            }
        }
        let mut faces = faces.into_values().collect::<Vec<_>>();
        faces.sort_by_key(|face| face.selector.as_ref().map(String::len));
        Ok(PrintItem {
            title: title(&first.title),
            scope: first.print_group.clone(),
            edition: first.printing_name.clone(),
            numbers: aliases.iter().map(|(_, n)| (*n).clone()).collect(),
            faces,
            groups: BTreeSet::new(),
            variants: first.faces.len() == 1 && ids.len() > 1,
            card_ids: BTreeSet::new(),
            preference: (same_edition
                && crate::print_group_for_language(&first.language)
                    == Some(first.print_group.as_str()))
            .then(|| EditionPreference {
                card_id: first.card_id.clone(),
                priority,
            }),
        })
    }
}
