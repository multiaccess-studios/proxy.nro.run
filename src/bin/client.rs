use std::{
    collections::{HashMap, HashSet},
    io::Cursor,
    sync::{Arc, Mutex},
};

use anyhow::Context;
use codee::{Decoder, Encoder};
use futures::{StreamExt, stream::FuturesUnordered};
use image::{DynamicImage, ImageReader, imageops::overlay};
use leptos::{
    html::{Button, Dialog},
    leptos_dom::logging::console_warn,
    prelude::*,
    task::spawn_local,
};
use leptos_use::on_click_outside;
use leptos_use::storage::use_session_storage;
use nucleo_matcher::{
    Matcher,
    pattern::{CaseMatching, Normalization, Pattern},
};
use printpdf::{
    ImageCompression, ImageOptimizationOptions, LinePoint, Mm, Op, PaintMode, PdfDocument, PdfPage,
    PdfSaveOptions, Point, Polygon, PolygonRing, RawImage, WindingOrder, XObjectTransform,
};
use proxy_elev::{
    BleedMode, CARD_ASSET_CATALOG_URL, CutIndicator, FilledCardSlot, MultiLibrary,
    PROXY_ASSET_BASE_URL, PROXY_CARD_INDEX_URL, PrintConfig, PrintFile, PrintSize,
    print_catalogue::{PrintCatalogue, PrintImage},
};
use reactive_stores::{Store, Subfield};
use regex::Regex;
use serde::{Deserialize, Serialize};
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{Blob, Url, js_sys::Uint8Array};

fn normalize_request_url(url: &str) -> String {
    if url.starts_with('/') {
        if let Some(window) = web_sys::window() {
            if let Ok(origin) = window.location().origin() {
                return format!("{origin}{url}");
            }
        }
    }
    url.to_string()
}

fn log_error<T>(result: anyhow::Result<T>) -> Option<T> {
    result
        .map_err(|error| console_warn(&format!("{error:#}")))
        .ok()
}

#[derive(Clone, Copy)]
struct PrintJob {
    cards: StoredValue<Arc<PrintCatalogue>>,
    file: Signal<PrintFile>,
    set_file: WriteSignal<PrintFile>,
    config: Signal<PrintConfig>,
    set_config: WriteSignal<PrintConfig>,
    print_error: RwSignal<Option<String>>,
    importing: RwSignal<bool>,
}

async fn fetch_card_text(url: &str) -> anyhow::Result<Option<String>> {
    use anyhow::ensure;
    const LIMIT: usize = 16 * 1024 * 1024;
    let fetch = async {
        let url = normalize_request_url(url);
        let request = reqwest::Client::new().get(url);
        #[cfg(target_arch = "wasm32")]
        let request = request.fetch_credentials_omit();
        let response = request.send().await?;
        if response.status() == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let response = response.error_for_status()?;
        ensure!(
            response
                .content_length()
                .is_none_or(|length| length <= LIMIT as u64),
            "card feed is too large"
        );
        let bytes = response.bytes().await?;
        ensure!(bytes.len() <= LIMIT, "card feed is too large");
        Ok(Some(String::from_utf8(bytes.to_vec())?))
    };
    with_timeout(fetch).await
}

async fn with_timeout<T>(
    fetch: impl std::future::Future<Output = anyhow::Result<T>>,
) -> anyhow::Result<T> {
    let deadline = gloo_timers::future::TimeoutFuture::new(15_000);
    futures::pin_mut!(fetch, deadline);
    match futures::future::select(fetch, deadline).await {
        futures::future::Either::Left((result, _)) => result,
        futures::future::Either::Right(_) => anyhow::bail!("request timed out"),
    }
}

async fn fetch_official() -> anyhow::Result<PrintCatalogue> {
    let base = PROXY_ASSET_BASE_URL.trim_end_matches('/');
    let head = fetch_card_text(&format!("{base}/catalogs/v2/current.json"))
        .await?
        .context("missing public catalogue")?;
    let release = proxy_elev::public_catalogue::Official::from_head(head.as_bytes(), base)?;
    let document = fetch_card_text(&release.url())
        .await?
        .context("missing official catalogue")?;
    release.load(document.as_bytes(), &proxy_elev::MULTI_LIBRARY)
}

async fn fetch_cards() -> anyhow::Result<PrintCatalogue> {
    if !proxy_elev::use_v1() {
        return fetch_official().await;
    }
    let (proxy, general) = futures::join!(
        fetch_card_text(PROXY_CARD_INDEX_URL),
        fetch_card_text(CARD_ASSET_CATALOG_URL)
    );
    let mut state = proxy_elev::ActiveState {
        library: proxy_elev::MULTI_LIBRARY.clone(),
        published: proxy_elev::PublishedAssetIndex::default(),
    };
    if let Some(text) = log_error(proxy).flatten()
        && let Some(loaded) = log_error(proxy_elev::runtime_library::load_proxy_index(
            &state.library,
            &text,
            PROXY_ASSET_BASE_URL,
        ))
    {
        state = loaded;
    }
    if let Some(text) = log_error(general).flatten()
        && let Some(mut published) =
            log_error(proxy_elev::published_asset_index(&text, &state.library))
    {
        published.extend(state.published);
        state.published = published;
    }
    Ok(PrintCatalogue::from_v1(&state))
}

fn use_print_file() -> (Signal<PrintFile>, WriteSignal<PrintFile>) {
    let job = expect_context::<PrintJob>();
    (job.file, job.set_file)
}

fn use_print_config() -> (Signal<PrintConfig>, WriteSignal<PrintConfig>) {
    let job = expect_context::<PrintJob>();
    (job.config, job.set_config)
}

#[derive(Debug, Copy, Clone, Eq, PartialEq)]
pub enum OpenDialog {
    Edit(usize),
    Print,
    TtsExport,
    JnetImport,
    NrdbImport,
}

#[derive(Debug, Clone, Store)]
pub struct AppState {
    dialog: Option<OpenDialog>,
    printing: bool,
    selected_library: String,
}
fn use_open_dialog() -> Subfield<Store<AppState>, AppState, Option<OpenDialog>> {
    expect_context::<Store<AppState>>().dialog()
}
fn use_selected_library() -> Subfield<Store<AppState>, AppState, String> {
    expect_context::<Store<AppState>>().selected_library()
}
fn use_printing() -> Subfield<Store<AppState>, AppState, bool> {
    expect_context::<Store<AppState>>().printing()
}

pub struct RonSerdeCodec;

impl<T: Serialize> Encoder<T> for RonSerdeCodec {
    type Error = ron::Error;
    type Encoded = String;

    fn encode(val: &T) -> Result<Self::Encoded, Self::Error> {
        ron::to_string(val)
    }
}

impl<T> Decoder<T> for RonSerdeCodec
where
    for<'de> T: Deserialize<'de>,
{
    type Error = ron::error::SpannedError;
    type Encoded = str;

    fn decode(val: &Self::Encoded) -> Result<T, Self::Error> {
        ron::from_str(val)
    }
}

fn main() {
    console_error_panic_hook::set_once();
    leptos::mount::mount_to_body(Root);
}

#[component]
fn Root() -> impl IntoView {
    let catalogue = RwSignal::new(None);
    let failed = RwSignal::new(false);
    spawn_local(async move {
        let (cards, local) = futures::join!(fetch_cards(), async {
            match fetch_card_text("/local-assets/manifest.local.ron").await {
                Ok(None) => fetch_card_text("/manifest.local.ron").await,
                result => result,
            }
        });
        let mut cards = log_error(cards).unwrap_or_else(|| {
            failed.set(true);
            PrintCatalogue::default()
        });
        if let Some(text) = log_error(local).flatten()
            && let Some(overlay) =
                log_error(ron::from_str::<MultiLibrary>(&text).map_err(Into::into))
        {
            cards.overlay(&overlay);
        }
        catalogue.set(Some(Arc::new(cards)));
    });
    view! {
        <div class="bg-zinc-900 grid auto-rows-[min-content_1fr_min-content] gap-2 h-screen"
            aria-busy=move || catalogue.with(Option::is_none).to_string()>
            {move || match catalogue.get() {
                Some(cards) => view! { <Workspace cards failed=failed.get() /> }.into_any(),
                None => view! { <p role="status" class="p-4">"Loading the card catalogue…"</p> }.into_any(),
            }}
        </div>
    }
}

#[component]
fn Workspace(cards: Arc<PrintCatalogue>, failed: bool) -> impl IntoView {
    provide_context(Store::new(AppState {
        dialog: None,
        printing: false,
        selected_library: "english".to_string(),
    }));
    let (file, set_file, _) = use_session_storage::<PrintFile, RonSerdeCodec>("print-set-v0");
    let mut restored = file.get_untracked();
    for slot in &mut restored.slots {
        if matches!(
            slot,
            FilledCardSlot::Card {
                local_digest: None,
                ..
            }
        ) && let Some((_, face)) = cards.resolve(slot)
            && matches!(face.image, Some(PrintImage::Local(_)))
        {
            *slot = face.slot.clone();
        }
    }
    if restored != file.get_untracked() {
        set_file.set(restored);
    }
    let (config, set_config, _) =
        use_session_storage::<PrintConfig, RonSerdeCodec>("print-config-v0");
    provide_context(PrintJob {
        cards: StoredValue::new(cards),
        file,
        set_file,
        config,
        set_config,
        print_error: RwSignal::new(None),
        importing: RwSignal::new(false),
    });
    view! {
        <div>
            {failed.then(|| view! {
                <p role="alert" class="bg-red-800 text-white p-2">"The public card catalogue could not be verified. Reload to try again. Your saved list is unchanged."</p>
            })}
            <InputLineNew />
        </div>
        <div class="p-4 overflow-y-scroll">
            <DecklistView failed />
            <OpenDialog />
        </div>
        <ControlConfig failed />
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
enum Choice {
    Item(usize),
    Face(usize, usize),
    Group(String),
}

impl Choice {
    fn add(&self, cards: &PrintCatalogue, scope: &str, file: &mut PrintFile) {
        match self {
            Self::Item(i) => cards.items[*i].add_to(file),
            Self::Face(i, j) => file.slots.push(cards.items[*i].faces[*j].slot.clone()),
            Self::Group(group) => {
                for item in &cards.items {
                    if item.scope == scope && item.groups.contains(group) {
                        item.add_to(file);
                    }
                }
            }
        }
    }

    fn label(&self, cards: &PrintCatalogue) -> String {
        match self {
            Self::Item(i) => cards.items[*i].label(),
            Self::Face(i, j) => {
                let face = &cards.items[*i].faces[*j];
                format!(
                    "{} · Face {} · {}",
                    face.title,
                    face.selector.as_deref().unwrap_or_default(),
                    cards.items[*i].label()
                )
            }
            Self::Group(name) => name.clone(),
        }
    }
}

#[derive(Clone, Default, PartialEq)]
struct SearchMatches {
    entries: Vec<Choice>,
    ambiguous: bool,
}

impl SearchMatches {
    fn preferred_title(&self, name: &str, cards: &PrintCatalogue) -> Option<Choice> {
        let mut candidates = Vec::new();
        for entry in &self.entries {
            let Choice::Item(i) = entry else {
                return None;
            };
            if cards.items[*i]
                .numbers
                .iter()
                .any(|n| n.to_lowercase() == name)
            {
                return None;
            }
            candidates.push(*i);
        }
        cards.preferred_printing(&candidates).map(Choice::Item)
    }
}

#[derive(PartialEq)]
struct SearchIndex {
    names: Vec<String>,
    choices: HashMap<String, SearchMatches>,
}

impl SearchIndex {
    fn new(cards: &PrintCatalogue, scope: &str) -> Self {
        let mut choices = HashMap::<String, SearchMatches>::new();
        let mut add = |name: &str, entry: Choice| {
            if !name.is_empty() {
                let entries = &mut choices.entry(name.to_lowercase()).or_default().entries;
                if !entries.contains(&entry) {
                    entries.push(entry);
                }
            }
        };
        for (i, item) in cards
            .items
            .iter()
            .enumerate()
            .filter(|(_, item)| item.scope == scope)
        {
            add(&item.title.title, Choice::Item(i));
            add(&item.title.stripped_title, Choice::Item(i));
            for number in &item.numbers {
                add(number, Choice::Item(i));
            }
            for (j, face) in item.faces.iter().enumerate() {
                if let Some(selector) = &face.selector {
                    for number in &item.numbers {
                        add(&format!("{number}.{selector}"), Choice::Face(i, j));
                    }
                    if face.title != item.title.title {
                        add(&face.title, Choice::Face(i, j));
                    }
                }
            }
            for group in &item.groups {
                add(group, Choice::Group(group.clone()));
            }
        }
        for (name, matches) in &mut choices {
            if matches.entries.len() < 2 {
                continue;
            }
            if let Some(preferred) = matches.preferred_title(name, cards) {
                matches.entries.sort_by_key(|entry| *entry != preferred);
            } else {
                matches.ambiguous = true;
            }
        }
        let mut names = choices.keys().cloned().collect::<Vec<_>>();
        names.sort();
        Self { names, choices }
    }

    fn search(&self, input: &str, matcher: &mut Matcher) -> SearchMatches {
        let input = input.trim().to_lowercase();
        if input.is_empty() {
            return SearchMatches::default();
        }
        let exact = self.choices.get(&input);
        if input.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
            return exact.cloned().unwrap_or_default();
        }
        let pattern = Pattern::parse(&input, CaseMatching::Ignore, Normalization::Smart);
        let mut ranked = exact
            .into_iter()
            .chain(
                pattern
                    .match_list(&self.names, matcher)
                    .into_iter()
                    .map(|(name, _)| &self.choices[name]),
            )
            .peekable();
        let Some(&top) = ranked.peek() else {
            return SearchMatches::default();
        };
        let mut seen = HashSet::new();
        let entries = ranked
            .flat_map(|group| &group.entries)
            .filter(|choice| seen.insert(*choice))
            .take(5.max(top.entries.len()))
            .cloned()
            .collect();
        SearchMatches {
            entries,
            ambiguous: top.ambiguous,
        }
    }
}

#[component]
fn InputLineNew() -> impl IntoView {
    let (_, set_file) = use_print_file();
    let selected = use_selected_library();
    let mut config = nucleo_matcher::Config::DEFAULT;
    config.ignore_case = true;
    config.normalize = true;
    config.prefer_prefix = true;
    let matcher = Mutex::new(Matcher::new(config));
    let (input, set_input) = signal(String::new());
    let catalogue = expect_context::<PrintJob>().cards;
    let cards = catalogue.get_value();
    let mut scopes = cards
        .items
        .iter()
        .map(|item| item.scope.clone())
        .collect::<std::collections::BTreeSet<_>>();
    scopes.remove("english");
    let index = Memo::new(move |_| SearchIndex::new(&cards, &selected.get()));
    let found = Memo::new(move |_| {
        index
            .read()
            .search(&input.get(), &mut matcher.lock().unwrap())
    });
    let ambiguous = move || found.read().ambiguous;
    let add = move |entry: &Choice| {
        let cards = catalogue.get_value();
        set_file.update(|file| entry.add(&cards, &selected.get_untracked(), file));
    };
    view! {
        <div class="bg-zinc-700 p-2 shadow-lg">
            <form
                class="grid grid-cols-[1fr_min-content] md:grid-cols-[min-content_1fr_min-content] gap-2"
                on:submit=move |ev| {
                    ev.prevent_default();
                    if !ambiguous() && let Some(choice) = found.read().entries.first() { add(choice); }
                }
            >
                <select class="col-span-full md:col-[unset] px-2" on:change=move |ev| selected.set(event_target_value(&ev))>
                    <option value="english">{"NSG English"}</option>
                    {scopes.into_iter().map(|name| view! { <option value=name.clone()>{name.clone()}</option> }).collect_view()}
                </select>
                <input type="text" name="data-search"
                    class="bg-zinc-900 border-1 border-white py-2 px-4 rounded-md"
                    on:input=move |ev| set_input.set(event_target_value(&ev))
                    prop:value=input />
                <button type="submit" disabled=ambiguous
                    class="bg-blue-800 hover:bg-blue-600 py-2 px-4 rounded-lg cursor-pointer font-bold text-lg"
                >{"+"}</button>
                <div class="col-span-full flex gap-2 overflow-x-scroll">
                    <Show when=ambiguous>
                        <span class="p-2">"Choose a printing"</span>
                    </Show>
                    <Show when=move || found.read().entries.is_empty()>
                        <div class="bg-slate-800 py-2 px-4 rounded-lg text-nowrap">"No matches found..."</div>
                    </Show>
                    <For each=move || found.get().entries.into_iter().enumerate() key=|(i, choice)| (*i, choice.clone())
                        children=move |(i, choice)| {
                            let name = choice.label(&catalogue.get_value());
                            let classes = if i == 0 {
                                "bg-blue-800 hover:bg-blue-600 py-2 px-4 rounded-lg cursor-pointer text-nowrap"
                            } else {
                                "bg-zinc-800 hover:bg-zinc-600 py-2 px-4 rounded-lg cursor-pointer text-nowrap"
                            };
                            view! { <button type="button" class=classes on:click=move |_| add(&choice)>{name}</button> }
                        }
                    />
                </div>
            </form>
        </div>
    }
}

#[component]
fn DecklistView(failed: bool) -> impl IntoView {
    let (file, _) = use_print_file();
    let open_dialog = use_open_dialog();
    let unavailable = if failed {
        "Catalogue unavailable. Reload to retry."
    } else {
        "Saved artwork unavailable. Select it again or remove it."
    };
    view! {
        <div class="flex flex-wrap gap-2 justify-center">
            <For each=move || file.with(|file| file.slots.clone()).into_iter().enumerate()
                key=|(i, slot)| (*i, slot.clone())
                children=move |(i, slot)| {
                    let cards = expect_context::<PrintJob>().cards.get_value();
                    let selected = move || open_dialog.get() == Some(OpenDialog::Edit(i));
                    let face = cards.resolve(&slot).map(|(_, face)| face);
                    let artwork = face.and_then(|f| f.image.as_ref().map(|img| (f, img)));
                    view! {
                        <button class="relative" on:click=move |_| open_dialog.set(Some(OpenDialog::Edit(i)))>
                            {match artwork {
                                Some((f, image)) => view! {
                                    {matches!(image, PrintImage::Local(_)).then(|| view! {
                                        <span class="absolute top-1 right-1 z-10 text-[10px] font-bold bg-amber-500 text-black px-1 rounded">"LOCAL"</span>
                                    })}
                                    <img class:ring-4=selected class="ring-blue-800 w-24 cursor-pointer" src=image.url().to_owned() alt=f.title.clone() />
                                }.into_any(),
                                None => view! {
                                    <span class="block w-40 p-2 border border-amber-500">
                                        {if face.is_some() { "Local artwork missing. Supply an image or remove this card." } else { unavailable }}
                                    </span>
                                }.into_any(),
                            }}
                        </button>
                    }
                }
            />
        </div>
    }
}

#[component]
fn OpenDialog() -> impl IntoView {
    let open_dialog = use_open_dialog();

    let modal_ref = NodeRef::<Dialog>::new();
    let importing = expect_context::<PrintJob>().importing;
    let _ = on_click_outside(modal_ref, move |_| {
        if !importing.get_untracked() {
            open_dialog.set(None);
        }
    });

    move || {
        if let Some(open_dialog) = open_dialog.get() {
            view! {
                <div class="absolute top-0 left-0 w-full h-full bg-black/50 cursor-pointer" />
                <dialog
                    role="dialog"
                    class="absolute top-1/2 left-1/2 transform -translate-x-1/2 -translate-y-1/2 min-w-[min(80ch,80%)] p-4 flex flex-col gap-2 rounded-lg"
                    node_ref=modal_ref
                    open
                >
                    {move || match open_dialog {
                        OpenDialog::Edit(_) => view! { <DialogContentCard /> }.into_any(),
                        OpenDialog::Print => view! { <PrintContent /> }.into_any(),
                        OpenDialog::JnetImport => view! { <ImportContent nrdb=false /> }.into_any(),
                        OpenDialog::NrdbImport => view! { <ImportContent nrdb=true /> }.into_any(),
                        OpenDialog::TtsExport => view! { <TtsExportContent /> }.into_any(),
                    }}
                </dialog>
            }.into_any()
        } else {
            view! {}.into_any()
        }
    }
}

#[component]
fn DialogContentCard() -> impl IntoView {
    let open_dialog = use_open_dialog();
    let (file, set_file) = use_print_file();
    let cards = expect_context::<PrintJob>().cards.get_value();
    let close_ref = NodeRef::<Button>::new();
    Effect::new(move |_| {
        if let Some(close) = close_ref.get() {
            let _ = close.focus();
        }
    });
    move || {
        let Some(OpenDialog::Edit(index)) = open_dialog.get() else {
            return ().into_any();
        };
        let Some(slot) = file.with(|file| file.slots.get(index).cloned()) else {
            return ().into_any();
        };
        let resolved = cards.resolve(&slot);
        let change = move |new: FilledCardSlot| {
            set_file.update(|file| {
                if let Some(current) = file.slots.get_mut(index) {
                    *current = new;
                }
            });
        };
        let name = resolved.map_or_else(
            || "Select the artwork again".to_owned(),
            |(_, face)| face.title.clone(),
        );
        let local =
            resolved.is_some_and(|(_, face)| matches!(face.image, Some(PrintImage::Local(_))));
        let options = if let Some((item, current)) = resolved {
            item.faces
                .iter()
                .filter_map(|face| {
                    let selector = face.selector.clone()?;
                    let selected = face.slot == current.slot;
                    let next = face.slot.clone();
                    Some(view! {
                        <button class="hover:bg-zinc-600 p-2 rounded-lg cursor-pointer"
                            class:bg-blue-800=selected class:bg-zinc-800=!selected
                            on:click=move |_| change(next.clone())>
                            {"Face "} {selector}
                        </button>
                    })
                })
                .collect_view()
                .into_any()
        } else if let Some(candidate) = cards.legacy_choice(&slot) {
            let next = candidate.slot.clone();
            view! {
                <button class="bg-blue-800 hover:bg-blue-600 p-2 rounded-lg cursor-pointer"
                    on:click=move |_| change(next.clone())>
                    {"Use current artwork for "} {candidate.title.clone()}
                </button>
            }
            .into_any()
        } else {
            ().into_any()
        };
        view! {
            <div class="flex justify-between items-start">
                <div class="flex items-center gap-2">
                    <p class="font-bold text-lg text-balance">{name}</p>
                    {local.then(|| view! { <span class="text-[10px] font-bold bg-amber-500 text-black px-1 rounded">"LOCAL"</span> })}
                </div>
                <button node_ref=close_ref class="cursor-pointer" on:click=move |_| open_dialog.set(None)>{"(close)"}</button>
            </div>
            <div class="flex gap-2 flex-wrap">
                <button class="bg-red-800 hover:bg-red-600 p-2 rounded-lg cursor-pointer"
                    on:click=move |_| {
                        set_file.update(|f| { f.slots.remove(index); });
                        open_dialog.set(None);
                    }
                >{"Remove"}</button>
                {options}
            </div>
        }.into_any()
    }
}

#[component]
fn PrintContent() -> impl IntoView {
    let controls = expect_context::<PrintJob>();
    let print_error = controls.print_error;
    let (print_config, set_print_config) = use_print_config();
    let printing = use_printing();
    let sizes = [PrintSize::A4, PrintSize::UsLetter];
    let cut_indicators = [CutIndicator::Lines, CutIndicator::Marks, CutIndicator::None];
    let bleed_modes = [
        BleedMode::None,
        BleedMode::Narrow,
        BleedMode::Medium,
        BleedMode::Wide,
    ];
    let is_printing = Memo::new(move |_| printing.get());
    let is_not_printing = Memo::new(move |_| !is_printing.get());
    let print_message = Memo::new(move |_| {
        if is_printing.get() {
            "Generating..."
        } else {
            "Generate PDF"
        }
    });
    view! {
        <div class="flex flex-col gap-2 h-full justify-between">
            <p class="text-lg font-bold">{"Print"}</p>
            <Show when=move || print_error.get().is_some()>
                <p role="alert" class="bg-red-800 text-white p-2">{move || print_error.get().unwrap_or_default()}</p>
            </Show>
            <p class="bg-red-800 text-white font-bold px-2 py-1 max-w-max">
                {"Remember to disable any margin when printing!"}
            </p>
            <div class="flex gap-2 items-center flex-wrap">
                <div class="font-bold w-full md:w-[unset]">Paper Size</div>
                <For
                    each=move || sizes
                    key=|size| *size
                    children=move |size| {
                        let selected = Memo::new(move |_| {
                            print_config.with(|print_config| print_config.print_size == size)
                        });
                        let not_selected = Memo::new(move |_| !selected.get());
                        view! {
                            <button
                                class="p-2 rounded-lg cursor-pointer"
                                class:bg-blue-800=selected
                                class:hover:bg-zinc-600=not_selected
                                class:bg-zinc-800=not_selected
                                on:click:target=move |_| {
                                    set_print_config.update(move |config| config.print_size = size);
                                }
                            >
                                {format!("{size}")}
                            </button>
                        }
                    }
                />
            </div>
            <div class="flex gap-2 items-center flex-wrap">
                <div class="font-bold w-full md:w-[unset]">Cut Indicator</div>
                <For
                    each=move || cut_indicators
                    key=|cut| *cut
                    children=move |cut| {
                        let selected = Memo::new(move |_| {
                            print_config.with(|print_config| print_config.cut_indicator == cut)
                        });
                        let not_selected = Memo::new(move |_| !selected.get());
                        view! {
                            <button
                                class="p-2 rounded-lg cursor-pointer"
                                class:bg-blue-800=selected
                                class:hover:bg-zinc-600=not_selected
                                class:bg-zinc-800=not_selected
                                on:click:target=move |_| {
                                    set_print_config.update(move |config| config.cut_indicator = cut);
                                }
                            >
                                {format!("{cut}")}
                            </button>
                        }
                    }
                />
            </div>
            <div class="flex gap-2 items-center flex-wrap">
                <div class="font-bold w-full md:w-[unset]">{"Bleed Mode"}</div>
                <For
                    each=move || bleed_modes
                    key=|bleed| *bleed
                    children=move |bleed| {
                        let selected = Memo::new(move |_| {
                            print_config.with(|print_config| print_config.bleed_mode == bleed)
                        });
                        let not_selected = Memo::new(move |_| !selected.get());
                        view! {
                            <button
                                class="p-2 rounded-lg cursor-pointer"
                                class:bg-blue-800=selected
                                class:hover:bg-zinc-600=not_selected
                                class:bg-zinc-800=not_selected
                                on:click:target=move |_| {
                                    set_print_config.update(move |config| config.bleed_mode = bleed);
                                }
                            >
                                {format!("{bleed}")}
                            </button>
                        }
                    }
                />
            </div>
            <div>
                <button
                    class="bg-green-800 hover:bg-green-600 p-2 rounded-lg cursor-pointer font-bold text-lg"
                    class:bg-green-800=is_not_printing
                    class:hover:bg-green-600=is_not_printing
                    class:bg-red-800=is_printing
                    disabled=is_printing
                    on:click:target=move |_| {
                        do_print(printing, controls);
                    }
                >
                    {print_message}
                </button>
            </div>
        </div>
    }
}

#[component]
fn TtsExportContent() -> impl IntoView {
    let controls = expect_context::<PrintJob>();
    let print_error = controls.print_error;
    let printing = use_printing();
    let is_printing = Memo::new(move |_| printing.get());
    let is_not_printing = Memo::new(move |_| !is_printing.get());
    let print_message_corp = Memo::new(move |_| {
        if is_printing.get() {
            "Generating..."
        } else {
            "Export Corp Deck"
        }
    });
    let print_message_runner = Memo::new(move |_| {
        if is_printing.get() {
            "Generating..."
        } else {
            "Export Runner Deck"
        }
    });
    view! {
        <div class="flex flex-col gap-2 h-full justify-between">
            <p class="text-lg font-bold">{"Print"}</p>
            <Show when=move || print_error.get().is_some()>
                <p role="alert" class="bg-red-800 text-white p-2">{move || print_error.get().unwrap_or_default()}</p>
            </Show>
            <p class="bg-red-800 text-white font-bold px-2 py-1 w-max">
                <a href="https://www.google.com/search?hl=en&q=tts%20custom%20decklist%20import">
                    {"How to import into TTS?"}
                </a>
            </p>
            <p class="bg-blue-800 text-white font-bold px-2 py-1 max-w-max">
                {"Corp Back URL: "} <code class="wrap-break-word">{CORP_TTS_BACK}</code>
            </p>
            <p class="bg-blue-800 text-white font-bold px-2 py-1 max-w-max">
                {"Runner Back URL: "} <code class="wrap-break-word">{RUNNER_TTS_BACK}</code>
            </p>
            <div class="flex gap-2">
                <button
                    class="bg-green-800 hover:bg-green-600 p-2 rounded-lg cursor-pointer font-bold text-lg"
                    class:bg-green-800=is_not_printing
                    class:hover:bg-green-600=is_not_printing
                    class:bg-red-800=is_printing
                    disabled=is_printing
                    on:click:target=move |_| {
                        do_tts_export(CORP_TTS_BACK.to_string(), printing, controls);
                    }
                >
                    {print_message_corp}
                </button>
                <button
                    class="bg-green-800 hover:bg-green-600 p-2 rounded-lg cursor-pointer font-bold text-lg"
                    class:bg-green-800=is_not_printing
                    class:hover:bg-green-600=is_not_printing
                    class:bg-red-800=is_printing
                    disabled=is_printing
                    on:click:target=move |_| {
                        do_tts_export(RUNNER_TTS_BACK.to_string(), printing, controls);
                    }
                >
                    {print_message_runner}
                </button>
            </div>
        </div>
    }
}

fn jnet_entries(text: &str) -> Vec<(String, usize)> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| {
            if let Some((count, name)) = line.split_once(char::is_whitespace)
                && let Ok(count) = count.parse::<usize>()
                && count > 0
            {
                (name.trim().to_owned(), count)
            } else {
                (line.to_owned(), 0)
            }
        })
        .collect()
}

#[component]
fn ImportContent(nrdb: bool) -> impl IntoView {
    let (input, set_input) = signal(String::new());
    let job = expect_context::<PrintJob>();
    let set_file = job.set_file;
    let cards = job.cards.get_value();
    let open_dialog = use_open_dialog();
    let busy = job.importing;
    let status = RwSignal::new(String::new());
    let submit = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        if busy.get_untracked() {
            return;
        }
        let text = input.get_untracked();
        let cards = cards.clone();
        busy.set(true);
        status.set(String::new());
        spawn_local(async move {
            let entries = if nrdb {
                fetch_nrdb(&text).await
            } else {
                Ok(jnet_entries(&text))
            };
            let entries = match entries {
                Ok(items) if !items.is_empty() => items,
                Ok(_) => {
                    status.set("No cards found.".into());
                    busy.set(false);
                    return;
                }
                Err(error) => {
                    status.set(error.to_string());
                    busy.set(false);
                    return;
                }
            };
            let mut skipped = Vec::new();
            let mut added = 0;
            set_file.update(|file| {
                let before = file.slots.len();
                for (name, count) in entries {
                    let item = if nrdb {
                        cards.by_number(&name)
                    } else {
                        cards.by_title(&name)
                    };
                    if let Some(item) = item
                        && count > 0
                    {
                        for _ in 0..count {
                            item.add_to(file);
                        }
                    } else if count == 0 {
                        skipped.push(name);
                    } else {
                        skipped.push(format!("{count} {name}"));
                    }
                }
                added = file.slots.len() - before;
            });
            busy.set(false);
            if skipped.is_empty() {
                open_dialog.set(None);
            } else {
                if !nrdb {
                    set_input.set(skipped.join("\n"));
                } else if added > 0 {
                    set_input.set(String::new());
                }
                status.set(format!(
                    "Added {added} images. Skipped invalid, unavailable or ambiguous entries — {}",
                    skipped.join(", ")
                ));
            }
        });
    };
    view! {
        <p class="text-lg font-bold">{if nrdb { "NRDB Import" } else { "JNET Import" }}</p>
        <p>{if nrdb { "Enter a public deck or decklist URL." } else { "Remember to add your ID after importing." }}</p>
        <form class="contents" on:submit=submit>
            {if nrdb {
                view! { <input type="text" class="bg-zinc-900 border-1 border-white p-2 rounded-md"
                    prop:value=input on:input=move |ev| set_input.set(event_target_value(&ev)) disabled=move || busy.get() /> }.into_any()
            } else {
                view! { <textarea class="bg-zinc-900 border-1 border-white p-2 rounded-md"
                    prop:value=input on:input=move |ev| set_input.set(event_target_value(&ev)) disabled=move || busy.get() /> }.into_any()
            }}
            <Show when=move || !status.read().is_empty()>
                <p role="alert" class="bg-red-800 text-white p-2">{move || status.get()}</p>
            </Show>
            <button type="submit" class="bg-green-800 hover:bg-green-600 p-2 rounded-lg cursor-pointer font-bold text-lg"
                disabled=move || busy.get()>{move || if busy.get() { "Importing…" } else { "Import" }}</button>
        </form>
    }
}

async fn fetch_nrdb(from: &str) -> anyhow::Result<Vec<(String, usize)>> {
    let pattern = Regex::new(r"(deck/view|decklist)/([0-9a-f-]+)(?:/|$|[?#])")?;
    let captures = pattern
        .captures(from.trim())
        .context("Enter a public NRDB deck or decklist URL.")?;
    let kind = if &captures[1] == "deck/view" {
        "deck"
    } else {
        "decklist"
    };
    let url = format!(
        "https://netrunnerdb.com/api/2.0/public/{kind}/{}",
        &captures[2]
    );
    let text = fetch_card_text(&url)
        .await
        .context("Could not load the NRDB deck.")?
        .context("Could not find the NRDB deck.")?;
    let response: serde_json::Value =
        serde_json::from_str(&text).context("Could not read the NRDB deck.")?;
    let cards = response["data"][0]["cards"]
        .as_object()
        .context("No deck found at that URL.")?;
    cards
        .iter()
        .map(|(code, count)| {
            let count = count.as_u64().context("Invalid card count.")?;
            Ok((code.clone(), usize::try_from(count)?))
        })
        .collect()
}

#[component]
fn ControlConfig(failed: bool) -> impl IntoView {
    let open_dialog = use_open_dialog();
    let (print_file, set_print_file) = use_print_file();

    let used_slots = Memo::new(move |_| print_file.read().slots.len());
    let total_pages = Memo::new(move |_| used_slots.get().div_ceil(9));
    let overflow = Memo::new(move |_| {
        let slots = used_slots.get();
        let mut modu = slots % 9;
        if modu == 0 && slots > 0 {
            modu = 9;
        }
        modu
    });
    view! {
        <div class="flex flex-wrap gap-2 py-2 px-4 bg-zinc-700 items-center justify-between">
            <p class="font-bold text-lg">{"Proxy.NRO"}</p>
            <div class="flex flex-wrap gap-2 items-center">
                <p>{used_slots}{"c "}{total_pages}{"p ("}{overflow}{")"}</p>
                <button
                    class="bg-green-800 hover:bg-green-600 p-2 rounded-lg cursor-pointer"
                    on:click:target=move |_| {
                        open_dialog.set(Some(OpenDialog::Print));
                    }
                >
                    {"Print"}
                </button>
                <button
                    class="bg-green-800 hover:bg-green-600 p-2 rounded-lg cursor-pointer"
                    on:click:target=move |_| {
                        open_dialog.set(Some(OpenDialog::TtsExport));
                    }
                >
                    {"TTS"}
                </button>
                <button
                    class="bg-zinc-800 hover:bg-zinc-600 p-2 rounded-lg cursor-pointer"
                    disabled=failed on:click:target=move |_| {
                        open_dialog.set(Some(OpenDialog::JnetImport));
                    }
                >
                    {"JNET"}
                </button>
                <button
                    class="bg-zinc-800 hover:bg-zinc-600 p-2 rounded-lg cursor-pointer"
                    disabled=failed on:click:target=move |_| {
                        open_dialog.set(Some(OpenDialog::NrdbImport));
                    }
                >
                    {"NRDB"}
                </button>
                <button
                    class="bg-red-800 hover:bg-red-600 p-2 rounded-lg cursor-pointer"
                    on:click:target=move |_| {
                        set_print_file.write().slots.clear();
                    }
                >
                    {"Clear"}
                </button>
            </div>
        </div>
    }
}

const CORP_TTS_BACK: &str = "https://nro-public.s3.nl-ams.scw.cloud/voluntary/public-assets/custom-assets/tts_card_backs/tts_corp_back.png";
const RUNNER_TTS_BACK: &str = "https://nro-public.s3.nl-ams.scw.cloud/voluntary/public-assets/custom-assets/tts_card_backs/tts_runner_back.png";

async fn download(image: &PrintImage) -> anyhow::Result<Vec<u8>> {
    let request = reqwest::Client::new().get(normalize_request_url(image.url()));
    #[cfg(target_arch = "wasm32")]
    let request = request.fetch_credentials_omit();
    let data = with_timeout(async { Ok(request.send().await?.error_for_status()?.bytes().await?) })
        .await?;
    image.verify(&data)?;
    Ok(data.to_vec())
}

fn export_images(controls: PrintJob) -> Option<Vec<PrintImage>> {
    controls.print_error.set(None);
    controls
        .file
        .with_untracked(|file| controls.cards.with_value(|cards| cards.images(file)))
        .map_err(|error| controls.print_error.set(Some(error.to_string())))
        .ok()
}

fn do_tts_export(
    back: String,
    printing: Subfield<Store<AppState>, AppState, bool>,
    controls: PrintJob,
) {
    let Some(images) = export_images(controls) else {
        return;
    };
    if images.len() > 69 {
        controls.print_error.set(Some("A Tabletop Simulator sheet holds 69 cards plus the back. Split this list into smaller decks to export it.".to_owned()));
        return;
    }
    let back = PrintImage::Legacy(back);
    printing.set(true);
    spawn_local(async move {
        let files_to_download = images
            .iter()
            .chain(std::iter::once(&back))
            .cloned()
            .collect::<HashSet<_>>();
        let downloaded_files = files_to_download
            .into_iter()
            .map(|url| async move {
                let bytes = download(&url).await?;
                let image = ImageReader::new(Cursor::new(bytes))
                    .with_guessed_format()?
                    .decode()?;
                Ok::<_, anyhow::Error>((url, image))
            })
            .collect::<FuturesUnordered<_>>()
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<anyhow::Result<HashMap<PrintImage, DynamicImage>>>();
        let mut downloaded_files = match downloaded_files {
            Ok(files) => files,
            Err(_) => {
                controls.print_error.set(Some(
                    "A card image could not be loaded or verified. Try again before exporting."
                        .to_owned(),
                ));
                printing.set(false);
                return;
            }
        };
        for image in downloaded_files.values_mut() {
            *image = image.resize_exact(405, 567, image::imageops::FilterType::CatmullRom);
        }
        let height = (images.len() as u32 + 1).div_ceil(10);
        let mut output = DynamicImage::new(4050, height * 567, image::ColorType::Rgba8);
        let mut row = 0;
        let mut column = 0;
        for (i, url) in images.iter().enumerate() {
            column = i % 10;
            row = i / 10;
            let slot_image = &downloaded_files[url];
            overlay(
                &mut output,
                slot_image,
                column as i64 * 405,
                row as i64 * 567,
            );
        }
        column += 1;
        if column == 10 {
            column = 0;
            row += 1;
        }
        let back_image = &downloaded_files[&back];
        for column in column..10 {
            overlay(
                &mut output,
                back_image,
                column as i64 * 405,
                row as i64 * 567,
            );
        }

        let mut output_bytes = Cursor::new(Vec::new());
        output
            .write_to(&mut output_bytes, image::ImageFormat::Png)
            .expect("Cannot write to bytes");
        let output_bytes = output_bytes.into_inner();
        let js_bytes = Uint8Array::new_with_length(output_bytes.len() as u32);
        js_bytes.copy_from(&output_bytes);
        let js_array = JsValue::from(Box::new([js_bytes]) as Box<[_]>);
        let js_bytes_blob = Blob::new_with_buffer_source_sequence(&js_array).expect("blob");
        let link = document()
            .create_element("a")
            .expect("element")
            .dyn_into::<web_sys::HtmlAnchorElement>()
            .expect("anchor");
        let url = Url::create_object_url_with_blob(&js_bytes_blob).expect("url");
        link.set_href(&url);
        link.set_download("proxies.png");
        let body = document().body().expect("body");
        let cld = body.append_child(&link).expect("append");
        link.click();
        body.remove_child(&cld).expect("remove");
        Url::revoke_object_url(&url).expect("revoke");
        printing.set(false);
    });
}

#[allow(clippy::too_many_lines)]
#[allow(clippy::cast_possible_truncation)]
fn do_print(printing: Subfield<Store<AppState>, AppState, bool>, controls: PrintJob) {
    let Some(images) = export_images(controls) else {
        return;
    };
    let print_config = controls.config.get_untracked();
    printing.set(true);
    spawn_local(async move {
        let mut doc = PdfDocument::new("proxies");
        let files_to_download = images.iter().cloned().collect::<HashSet<_>>();
        let downloaded_files = files_to_download
            .into_iter()
            .map(|url| async move {
                let bytes = download(&url).await?;
                let mut errs = Vec::new();
                let image = RawImage::decode_from_bytes_async(&bytes, &mut errs)
                    .await
                    .map_err(|error| anyhow::anyhow!(error))?;
                Ok::<_, anyhow::Error>((url, image))
            })
            .collect::<FuturesUnordered<_>>()
            .collect::<Vec<_>>()
            .await
            .into_iter()
            .collect::<anyhow::Result<HashMap<PrintImage, RawImage>>>();
        let downloaded_files = match downloaded_files {
            Ok(files) => files,
            Err(_) => {
                controls.print_error.set(Some(
                    "A card image could not be loaded or verified. Try again before generating the PDF."
                        .to_owned(),
                ));
                printing.set(false);
                return;
            }
        };

        let mut page_ops: Vec<Vec<Op>> = vec![vec![]; images.len().div_ceil(9)];
        let transforms = (0..9)
            .map(|slot| {
                let (x, y, scale) = print_config.slot(slot);
                XObjectTransform {
                    translate_x: Some(Mm(x).into()),
                    translate_y: Some(Mm(y).into()),
                    scale_x: Some(scale),
                    scale_y: Some(scale),
                    dpi: Some(300.0),
                    ..Default::default()
                }
            })
            .collect::<Vec<_>>();
        let marks = print_config
            .marks()
            .into_iter()
            .map(|(x1, x2, y1, y2)| Op::DrawPolygon {
                polygon: Polygon {
                    rings: vec![PolygonRing {
                        points: vec![
                            LinePoint {
                                p: Point::new(Mm(x1), Mm(y1)),
                                bezier: false,
                            },
                            LinePoint {
                                p: Point::new(Mm(x2), Mm(y1)),
                                bezier: false,
                            },
                            LinePoint {
                                p: Point::new(Mm(x2), Mm(y2)),
                                bezier: false,
                            },
                            LinePoint {
                                p: Point::new(Mm(x1), Mm(y2)),
                                bezier: false,
                            },
                        ],
                    }],
                    mode: PaintMode::Fill,
                    winding_order: WindingOrder::NonZero,
                },
            })
            .collect::<Vec<_>>();
        for (i, url) in images.iter().enumerate() {
            let page_index = (i + 1).div_ceil(9) - 1;
            let page_slot = i % 9;
            let id = doc.add_image(&downloaded_files[url]);
            let object = Op::UseXobject {
                id,
                transform: transforms[page_slot],
            };
            page_ops[page_index].push(object);
        }
        for page in &mut page_ops {
            page.extend(marks.clone());
        }

        let (page_width, page_height) = print_config.paper();
        let pages = page_ops
            .into_iter()
            .map(|ops| PdfPage::new(Mm(page_width), Mm(page_height), ops))
            .collect();
        let pdf_bytes = doc.with_pages(pages).save(
            &PdfSaveOptions {
                image_optimization: Some(ImageOptimizationOptions {
                    quality: None,
                    max_image_size: None,
                    dither_greyscale: None,
                    convert_to_greyscale: None,
                    auto_optimize: None,
                    format: Some(ImageCompression::Flate),
                }),
                ..PdfSaveOptions::default()
            },
            &mut vec![],
        );
        let js_bytes = Uint8Array::new_with_length(pdf_bytes.len() as u32);
        js_bytes.copy_from(&pdf_bytes);
        let js_array = JsValue::from(Box::new([js_bytes]) as Box<[_]>);
        let js_bytes_blob = Blob::new_with_buffer_source_sequence(&js_array).expect("blob");
        let link = document()
            .create_element("a")
            .expect("element")
            .dyn_into::<web_sys::HtmlAnchorElement>()
            .expect("anchor");
        let url = Url::create_object_url_with_blob(&js_bytes_blob).expect("url");
        link.set_href(&url);
        link.set_download("proxies.pdf");
        let body = document().body().expect("body");
        let cld = body.append_child(&link).expect("append");
        link.click();
        body.remove_child(&cld).expect("remove");
        Url::revoke_object_url(&url).expect("revoke");
        printing.set(false);
    });
}
