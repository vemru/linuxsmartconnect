//! Photos Browser Page (`smartconnect-gui`).
//! Browses camera roll and screenshots over the FUSE storage mount.

use std::cell::{Cell, RefCell};
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::prefs;

const PHOTOS_PER_PAGE: usize = 48;
const THUMBNAIL_SIZE: i32 = 240;
const THUMBNAIL_WORKERS: usize = 3;
const MAX_CACHED_THUMBNAILS: usize = 512;
const MAX_THUMBNAIL_CACHE_BYTES: u64 = 96 * 1024 * 1024;
static NEXT_TEMP_FILE_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub struct PhotoItem {
    pub path: PathBuf,
    pub name: String,
    pub mtime: u64,
    thumbnail_cache: Option<PathBuf>,
}

struct ThumbnailJob {
    path: PathBuf,
    cache_file: Option<PathBuf>,
    picture: glib::WeakRef<gtk::Picture>,
    page: std::rc::Weak<PhotosPage>,
    generation: u64,
}

thread_local! {
    static THUMBNAIL_QUEUE: RefCell<Option<(async_channel::Sender<ThumbnailJob>, async_channel::Receiver<ThumbnailJob>)>> = const { RefCell::new(None) };
}

pub struct PhotosPage {
    toasts: adw::ToastOverlay,
    flow_box: gtk::FlowBox,
    status_label: gtk::Label,
    refresh_btn: gtk::Button,
    save_btn: gtk::Button,
    copy_btn: gtk::Button,
    previous_btn: gtk::Button,
    next_btn: gtk::Button,
    page_label: gtk::Label,
    action_bar: gtk::ActionBar,
    empty_banner: adw::StatusPage,
    scrolled: gtk::ScrolledWindow,
    photos: RefCell<Vec<PhotoItem>>,
    page: Cell<usize>,
    storage_blocked: Cell<bool>,
    request_generation: Cell<u64>,
    thumbnail_generation: Cell<u64>,
}

impl PhotosPage {
    pub fn build(toasts: &adw::ToastOverlay) -> (Rc<Self>, gtk::Widget) {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .margin_top(24)
            .margin_bottom(24)
            .margin_start(20)
            .margin_end(20)
            .build();

        let header = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .build();
        let title_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .hexpand(true)
            .build();
        let title = gtk::Label::builder()
            .label("Camera roll")
            .xalign(0.0)
            .css_classes(["title-2"])
            .build();
        let status_label = gtk::Label::builder()
            .label("Your phone photos will appear here")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        title_box.append(&title);
        title_box.append(&status_label);
        header.append(&title_box);

        let refresh_btn = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text("Refresh Photos")
            .build();
        refresh_btn.add_css_class("flat");
        header.append(&refresh_btn);
        root.append(&header);

        let flow_box = gtk::FlowBox::builder()
            .valign(gtk::Align::Start)
            .homogeneous(true)
            .column_spacing(16)
            .row_spacing(20)
            .min_children_per_line(1)
            .max_children_per_line(8)
            .tooltip_text("Select photos to copy or save. Double-click to open.")
            .activate_on_single_click(false)
            .selection_mode(gtk::SelectionMode::Multiple)
            .build();
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .vexpand(true)
            .child(&flow_box)
            .build();
        scrolled.set_visible(false);
        let empty_banner = adw::StatusPage::builder()
            .icon_name("camera-photo-symbolic")
            .title("Photos are ready to browse")
            .description("Open this page to scan the mounted phone storage")
            .vexpand(true)
            .build();
        root.append(&scrolled);
        root.append(&empty_banner);

        let navigation = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .halign(gtk::Align::Center)
            .build();
        let previous_btn = gtk::Button::with_label("Previous");
        previous_btn.add_css_class("flat");
        let page_label = gtk::Label::builder()
            .label("")
            .css_classes(["dim-label"])
            .build();
        let next_btn = gtk::Button::with_label("Next");
        next_btn.add_css_class("flat");
        previous_btn.set_visible(false);
        next_btn.set_visible(false);
        page_label.set_visible(false);
        navigation.append(&previous_btn);
        navigation.append(&page_label);
        navigation.append(&next_btn);
        root.append(&navigation);

        let action_bar = gtk::ActionBar::builder().revealed(false).build();
        let save_btn = gtk::Button::builder()
            .label("Save to Downloads")
            .css_classes(["suggested-action"])
            .build();
        let copy_btn = gtk::Button::builder().label("Copy files").build();
        action_bar.pack_start(&save_btn);
        action_bar.pack_start(&copy_btn);
        root.append(&action_bar);

        let page = Rc::new(Self {
            toasts: toasts.clone(),
            flow_box,
            status_label,
            refresh_btn,
            save_btn,
            copy_btn,
            previous_btn,
            next_btn,
            page_label,
            action_bar,
            empty_banner,
            scrolled,
            photos: RefCell::new(Vec::new()),
            page: Cell::new(0),
            storage_blocked: Cell::new(false),
            request_generation: Cell::new(0),
            thumbnail_generation: Cell::new(0),
        });
        page.connect_signals();

        let clamp = adw::Clamp::builder()
            .maximum_size(1200)
            .tightening_threshold(780)
            .child(&root)
            .build();
        (page, clamp.upcast())
    }

    fn connect_signals(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.refresh_btn.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.start_scan(true);
            }
        });

        let weak = Rc::downgrade(self);
        self.flow_box
            .connect_selected_children_changed(move |flow_box| {
                if let Some(page) = weak.upgrade() {
                    page.action_bar
                        .set_revealed(!flow_box.selected_children().is_empty());
                }
            });

        let weak = Rc::downgrade(self);
        self.flow_box.connect_child_activated(move |_, child| {
            if let Some(page) = weak.upgrade() {
                page.open_photo(child.index() as usize);
            }
        });

        let weak = Rc::downgrade(self);
        self.previous_btn.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                if page.page.get() > 0 {
                    page.page.set(page.page.get() - 1);
                    page.show_page();
                }
            }
        });

        let weak = Rc::downgrade(self);
        self.next_btn.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                let page_count = page_count(page.photos.borrow().len());
                if page.page.get() + 1 < page_count {
                    page.page.set(page.page.get() + 1);
                    page.show_page();
                }
            }
        });

        let weak = Rc::downgrade(self);
        self.save_btn.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.save_selected();
            }
        });

        let weak = Rc::downgrade(self);
        self.copy_btn.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.copy_selected();
            }
        });
    }

    /// Revoke pending scan and thumbnail results before the mount disappears.
    pub fn update_storage(self: &Rc<Self>, reason: Option<String>, visible: bool) {
        let was_blocked = self.storage_blocked.replace(reason.is_some());
        if let Some(reason) = reason {
            self.request_generation
                .set(self.request_generation.get().wrapping_add(1));
            self.refresh_btn.set_sensitive(false);
            self.set_status_page("Phone storage unavailable", &reason, "Access required");
        } else if was_blocked {
            self.refresh_btn.set_sensitive(true);
            if visible {
                self.reload();
            }
        }
    }

    /// The parent calls this when the Photos tab is first opened and on later visits.
    pub fn reload(self: &Rc<Self>) {
        self.start_scan(false);
    }

    fn start_scan(self: &Rc<Self>, force_scanning_ui: bool) {
        if !self.refresh_btn.is_sensitive() {
            return;
        }
        let keep_cached = keep_cached_gallery(
            self.photos.borrow().len(),
            self.storage_blocked.get(),
            force_scanning_ui,
        );
        let generation = self.request_generation.get().wrapping_add(1);
        self.request_generation.set(generation);
        if !keep_cached {
            self.refresh_btn.set_sensitive(false);
            self.set_status_page(
                "Scanning photos…",
                "Looking through the mounted phone storage",
                "Scanning phone storage…",
            );
        }

        let mount = prefs::load().files.mount_path();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                if !mount.is_dir() {
                    return Err(
                        "Phone storage is not mounted. Mount it in the Files tab.".to_string()
                    );
                }
                let items = scan_photos(&mount)?;
                prune_thumbnail_cache();
                Ok(items)
            })
            .await;

            if let Some(page) = weak.upgrade() {
                if page.request_generation.get() != generation {
                    return;
                }
                page.refresh_btn.set_sensitive(true);
                match result {
                    Ok(Ok(items)) => {
                        if keep_cached {
                            page.render_photos_keeping_view(items);
                        } else {
                            page.render_photos(items);
                        }
                    }
                    Ok(Err(error)) => {
                        if keep_cached {
                            page.toast(&error);
                        } else {
                            page.show_error(&error);
                        }
                    }
                    Err(_) => {
                        if keep_cached {
                            page.toast("The photo scanner could not start.");
                        } else {
                            page.show_error("The photo scanner could not start.");
                        }
                    }
                }
            }
        });
    }

    fn render_photos(self: &Rc<Self>, items: Vec<PhotoItem>) {
        *self.photos.borrow_mut() = items;
        self.page.set(0);
        self.show_page();
    }

    /// Apply a background revisit scan without jumping back to the first page.
    fn render_photos_keeping_view(self: &Rc<Self>, items: Vec<PhotoItem>) {
        let page = kept_page_index(self.page.get(), items.len());
        let scroll = self.scrolled.vadjustment().value();
        *self.photos.borrow_mut() = items;
        self.page.set(page);
        self.show_page();
        self.scrolled.vadjustment().set_value(scroll);
    }

    fn show_page(self: &Rc<Self>) {
        while let Some(child) = self.flow_box.first_child() {
            self.flow_box.remove(&child);
        }
        self.action_bar.set_revealed(false);
        self.scrolled.vadjustment().set_value(0.0);

        let total = self.photos.borrow().len();
        if total == 0 {
            self.set_status_page(
                "No photos found",
                "Mount phone storage in the Files tab, then refresh.",
                "0 photos found",
            );
            return;
        }

        self.empty_banner.set_visible(false);
        self.scrolled.set_visible(true);
        let multiple_pages = page_count(total) > 1;
        self.previous_btn.set_visible(multiple_pages);
        self.next_btn.set_visible(multiple_pages);
        self.page_label.set_visible(multiple_pages);
        let page_index = self.page.get().min(page_count(total).saturating_sub(1));
        self.page.set(page_index);
        let range = page_range(total, page_index, PHOTOS_PER_PAGE);
        self.status_label.set_label(&format!(
            "{} photo{}",
            total,
            if total == 1 { "" } else { "s" }
        ));
        self.page_label
            .set_label(&format!("{}–{} of {total}", range.start + 1, range.end));
        self.previous_btn.set_sensitive(page_index > 0);
        self.next_btn
            .set_sensitive(page_index + 1 < page_count(total));

        let thumbnail_generation = self.thumbnail_generation.get().wrapping_add(1);
        self.thumbnail_generation.set(thumbnail_generation);
        let mut jobs = Vec::with_capacity(range.len());
        let photos = self.photos.borrow();
        for item in photos[range.clone()].iter() {
            let card = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(6)
                .width_request(148)
                .build();
            let picture = gtk::Picture::builder()
                .content_fit(gtk::ContentFit::Cover)
                .width_request(148)
                .height_request(148)
                .alternative_text(&item.name)
                .build();
            picture.add_css_class("card");
            let label = gtk::Label::builder()
                .label(&item.name)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .max_width_chars(20)
                .halign(gtk::Align::Center)
                .css_classes(["caption"])
                .build();
            card.append(&picture);
            card.append(&label);
            self.flow_box.append(&card);

            {
                jobs.push(ThumbnailJob {
                    path: item.path.clone(),
                    cache_file: item.thumbnail_cache.clone(),
                    picture: picture.downgrade(),
                    page: Rc::downgrade(self),
                    generation: thumbnail_generation,
                });
            }
        }
        drop(photos);
        self.load_thumbnails(jobs);
    }

    fn load_thumbnails(self: &Rc<Self>, jobs: Vec<ThumbnailJob>) {
        let (sender, receiver) = THUMBNAIL_QUEUE.with(|queue| {
            let mut queue = queue.borrow_mut();
            if let Some((sender, receiver)) = queue.as_ref() {
                (sender.clone(), receiver.clone())
            } else {
                let (sender, receiver) = async_channel::bounded::<ThumbnailJob>(PHOTOS_PER_PAGE);
                for _ in 0..THUMBNAIL_WORKERS {
                    let receiver = receiver.clone();
                    glib::spawn_future_local(async move {
                        while let Ok(job) = receiver.recv().await {
                            let Some(page) = job.page.upgrade() else {
                                continue;
                            };
                            if page.thumbnail_generation.get() != job.generation {
                                continue;
                            }
                            drop(page);
                            let source_path = job.path.clone();
                            let cache_path = job.cache_file.clone();
                            let result = gio::spawn_blocking(move || {
                                create_thumbnail(&source_path, cache_path.as_deref())
                            })
                            .await;
                            let Ok(Some(thumbnail)) = result else {
                                continue;
                            };
                            let Some(page) = job.page.upgrade() else {
                                continue;
                            };
                            if page.thumbnail_generation.get() != job.generation {
                                continue;
                            }
                            if let Some(picture) = job.picture.upgrade() {
                                picture.set_paintable(Some(&thumbnail));
                            }
                        }
                    });
                }
                *queue = Some((sender.clone(), receiver.clone()));
                (sender, receiver)
            }
        });
        while receiver.try_recv().is_ok() {}
        for job in jobs {
            let _ = sender.try_send(job);
        }
    }

    fn set_status_page(&self, title: &str, description: &str, status: &str) {
        self.thumbnail_generation
            .set(self.thumbnail_generation.get().wrapping_add(1));
        *self.photos.borrow_mut() = Vec::new();
        while let Some(child) = self.flow_box.first_child() {
            self.flow_box.remove(&child);
        }
        self.status_label.set_label(status);
        self.empty_banner.set_title(title);
        self.empty_banner.set_description(Some(description));
        self.scrolled.set_visible(false);
        self.empty_banner.set_visible(true);
        self.previous_btn.set_visible(false);
        self.next_btn.set_visible(false);
        self.page_label.set_visible(false);
        self.action_bar.set_revealed(false);
    }

    fn show_error(&self, error: &str) {
        self.set_status_page("Photos couldn't be loaded", error, "Photo scan failed");
    }

    fn open_photo(&self, visible_index: usize) {
        let index = self.page.get() * PHOTOS_PER_PAGE + visible_index;
        let path = self
            .photos
            .borrow()
            .get(index)
            .map(|item| item.path.clone());
        let Some(path) = path else { return };
        glib::spawn_future_local(async move {
            let _ = gio::spawn_blocking(move || {
                let file = gio::File::for_path(path);
                gio::AppInfo::launch_default_for_uri(&file.uri(), None::<&gio::AppLaunchContext>)
            })
            .await;
        });
    }

    fn selected_paths(&self) -> Vec<PathBuf> {
        let start = self.page.get() * PHOTOS_PER_PAGE;
        let photos = self.photos.borrow();
        self.flow_box
            .selected_children()
            .iter()
            .filter_map(|child| photos.get(start + child.index() as usize))
            .map(|item| item.path.clone())
            .collect()
    }

    fn save_selected(self: &Rc<Self>) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        let downloads = std::env::var_os("XDG_DOWNLOAD_DIR")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .or_else(|| glib::user_special_dir(glib::UserDirectory::Downloads))
            .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Downloads")))
            .unwrap_or_else(|| PathBuf::from("."));
        self.save_btn.set_sensitive(false);
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result =
                gio::spawn_blocking(move || save_without_overwrite(&paths, &downloads)).await;
            if let Some(page) = weak.upgrade() {
                page.save_btn.set_sensitive(true);
                match result {
                    Ok(summary) => page.toast(&format!(
                        "{} saved · {} already existed · {} failed",
                        summary.saved, summary.existed, summary.failed
                    )),
                    Err(_) => page.toast("Could not save the selected photos"),
                }
            }
        });
    }

    fn copy_selected(&self) {
        let paths = self.selected_paths();
        if paths.is_empty() {
            return;
        }
        let Some(display) = gdk::Display::default() else {
            self.toast("Clipboard is unavailable");
            return;
        };
        let files: Vec<gio::File> = paths.iter().map(gio::File::for_path).collect();
        let file_list = gdk::FileList::from_array(&files);
        display.clipboard().set(&file_list);
        self.toast(&format!("Copied {} file(s) to clipboard", files.len()));
    }

    fn toast(&self, message: &str) {
        self.toasts.add_toast(adw::Toast::new(message));
    }
}

fn page_count(total: usize) -> usize {
    total.div_ceil(PHOTOS_PER_PAGE)
}

fn page_range(total: usize, page: usize, page_size: usize) -> std::ops::Range<usize> {
    let start = page.saturating_mul(page_size).min(total);
    let end = start.saturating_add(page_size).min(total);
    start..end
}

/// Keep a previous successful gallery on screen during a tab revisit rescan.
fn keep_cached_gallery(
    cached_count: usize,
    storage_blocked: bool,
    force_scanning_ui: bool,
) -> bool {
    cached_count > 0 && !storage_blocked && !force_scanning_ui
}

fn kept_page_index(current: usize, total: usize) -> usize {
    current.min(page_count(total).saturating_sub(1))
}

/// Scans DCIM and Pictures directories under a mounted phone storage path.
fn scan_photos(mount_dir: &Path) -> Result<Vec<PhotoItem>, String> {
    if !mount_dir.is_dir() {
        return Err("Phone storage is not mounted".to_string());
    }
    let subdirs = [
        mount_dir.join("DCIM/Camera"),
        mount_dir.join("DCIM/Screenshots"),
        mount_dir.join("Screenshots"),
        mount_dir.join("DCIM"),
        mount_dir.join("Pictures/Screenshots"),
        mount_dir.join("Pictures"),
    ];
    let cache_dir = thumbnail_cache_dir();
    let mut items = Vec::new();
    for dir in subdirs {
        if !dir.is_dir() {
            continue;
        }
        let entries = fs::read_dir(&dir)
            .map_err(|error| format!("Could not read {}: {error}", dir.display()))?;
        for entry in entries.flatten() {
            let path = entry.path();
            if !is_photo(&path) {
                continue;
            }
            if let Ok(metadata) = entry.metadata() {
                if !metadata.is_file() {
                    continue;
                }
                let mtime = metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|duration| duration.as_secs())
                    .unwrap_or(0);
                items.push(PhotoItem {
                    name: entry.file_name().to_string_lossy().to_string(),
                    thumbnail_cache: thumbnail_cache_path(&cache_dir, &path, &metadata),
                    path,
                    mtime,
                });
            }
        }
    }
    items.sort_by(|a, b| b.mtime.cmp(&a.mtime).then_with(|| a.name.cmp(&b.name)));
    items.dedup_by(|a, b| a.path == b.path);
    Ok(items)
}

fn is_photo(path: &Path) -> bool {
    let Some(extension) = path.extension().and_then(|extension| extension.to_str()) else {
        return false;
    };
    matches!(
        extension.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "heic" | "bmp"
    )
}

fn thumbnail_cache_dir() -> PathBuf {
    glib::user_cache_dir().join("smartconnect-linux/thumbnails")
}

fn thumbnail_cache_key(path: &Path, modified_nanos: u128, size: u64) -> u64 {
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    modified_nanos.hash(&mut hasher);
    size.hash(&mut hasher);
    THUMBNAIL_SIZE.hash(&mut hasher);
    hasher.finish()
}

fn thumbnail_cache_path(cache_dir: &Path, path: &Path, metadata: &fs::Metadata) -> Option<PathBuf> {
    let modified_nanos = metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_nanos();
    let key = thumbnail_cache_key(path, modified_nanos, metadata.len());
    Some(cache_dir.join(format!("{key:016x}.jpg")))
}

/// Decode once off the UI thread. A read-only cache must not prevent previews.
fn create_thumbnail(path: &Path, cache_file: Option<&Path>) -> Option<gdk::Texture> {
    use gtk::gdk_pixbuf::Pixbuf;
    let load = |source: &Path| {
        Pixbuf::from_file_at_scale(source, THUMBNAIL_SIZE, THUMBNAIL_SIZE, true).ok()
    };
    let pixbuf = if let Some(hit) = cache_file.and_then(load) {
        hit
    } else {
        let image = load(path)?;
        let image = image.apply_embedded_orientation().unwrap_or(image);
        if let Some(cache) = cache_file {
            use std::os::unix::fs::DirBuilderExt;
            if let Some(parent) = cache.parent() {
                let _ = fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(parent);
            }
            let id = NEXT_TEMP_FILE_ID.fetch_add(1, Ordering::Relaxed);
            let temp = cache.with_extension(format!("{}.{id}.tmp", std::process::id()));
            if image.savev(&temp, "jpeg", &[("quality", "82")]).is_err()
                || fs::rename(&temp, cache).is_err()
            {
                let _ = fs::remove_file(temp);
            }
        }
        image
    };
    Some(gdk::Texture::for_pixbuf(&pixbuf))
}

fn prune_thumbnail_cache() {
    let directory = thumbnail_cache_dir();
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut files: Vec<(SystemTime, u64, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let metadata = entry.metadata().ok()?;
            if !metadata.is_file() || path.extension().is_none_or(|ext| ext != "jpg") {
                return None;
            }
            Some((
                metadata.modified().unwrap_or(UNIX_EPOCH),
                metadata.len(),
                path,
            ))
        })
        .collect();
    let mut total_bytes: u64 = files.iter().map(|(_, size, _)| *size).sum();
    if files.len() <= MAX_CACHED_THUMBNAILS && total_bytes <= MAX_THUMBNAIL_CACHE_BYTES {
        return;
    }
    files.sort_by_key(|(modified, _, _)| std::cmp::Reverse(*modified));
    while (files.len() > MAX_CACHED_THUMBNAILS || total_bytes > MAX_THUMBNAIL_CACHE_BYTES)
        && !files.is_empty()
    {
        let Some((_, size, path)) = files.pop() else {
            break;
        };
        if fs::remove_file(path).is_ok() {
            total_bytes = total_bytes.saturating_sub(size);
        }
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
struct SaveSummary {
    saved: usize,
    existed: usize,
    failed: usize,
}

fn save_without_overwrite(paths: &[PathBuf], destination: &Path) -> SaveSummary {
    let mut summary = SaveSummary::default();
    if fs::create_dir_all(destination).is_err() {
        summary.failed = paths.len();
        return summary;
    }
    for source in paths {
        let Some(name) = source.file_name() else {
            summary.failed += 1;
            continue;
        };
        let target = destination.join(name);
        let mut output = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                summary.existed += 1;
                continue;
            }
            Err(_) => {
                summary.failed += 1;
                continue;
            }
        };
        if fs::File::open(source)
            .and_then(|mut input| io::copy(&mut input, &mut output))
            .is_ok()
        {
            summary.saved += 1;
        } else {
            summary.failed += 1;
            drop(output);
            let _ = fs::remove_file(target);
        }
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn photo_extensions_are_case_insensitive_and_reject_other_files() {
        assert!(is_photo(Path::new("IMG_0001.JPG")));
        assert!(is_photo(Path::new("screenshot.png")));
        assert!(is_photo(Path::new("photo.webp")));
        assert!(is_photo(Path::new("camera.heic")));
        assert!(!is_photo(Path::new("document.pdf")));
        assert!(!is_photo(Path::new("notes.txt")));
    }

    #[test]
    fn missing_mount_is_reported_and_empty_mounted_directory_is_valid() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let missing = std::env::temp_dir().join(format!(
            "smartconnect-photos-missing-mount-{}-{nonce}",
            std::process::id()
        ));
        assert!(scan_photos(&missing).is_err());

        let empty = std::env::temp_dir().join(format!(
            "smartconnect-photos-empty-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&empty).unwrap();
        assert!(scan_photos(&empty).unwrap().is_empty());
        let _ = fs::remove_dir_all(empty);
    }

    #[test]
    fn pagination_covers_items_after_the_initial_page_without_overlap() {
        let first = page_range(302, 0, PHOTOS_PER_PAGE);
        assert_eq!(page_count(302), 7);
        let last = page_range(302, page_count(302) - 1, PHOTOS_PER_PAGE);
        assert_eq!(first, 0..48);
        assert_eq!(last, 288..302);
        assert!(page_range(302, 1, 48).start == first.end);
    }

    #[test]
    fn thumbnail_cache_identity_changes_with_source_metadata() {
        let path = Path::new("/phone/DCIM/photo.jpg");
        let original = thumbnail_cache_key(path, 10, 100);
        assert_ne!(original, thumbnail_cache_key(path, 11, 100));
        assert_ne!(original, thumbnail_cache_key(path, 10, 101));
        assert_ne!(
            original,
            thumbnail_cache_key(Path::new("/phone/other.jpg"), 10, 100)
        );
    }

    #[test]
    fn saving_never_overwrites_an_existing_download() {
        let root =
            std::env::temp_dir().join(format!("smartconnect-photos-save-{}", std::process::id()));
        let source = root.join("source");
        let destination = root.join("downloads");
        fs::create_dir_all(&root).unwrap();
        fs::write(&source, b"new contents").unwrap();
        fs::create_dir_all(&destination).unwrap();
        fs::write(destination.join("source"), b"keep me").unwrap();

        let result = save_without_overwrite(std::slice::from_ref(&source), &destination);
        assert_eq!(result.existed, 1);
        assert_eq!(fs::read(destination.join("source")).unwrap(), b"keep me");
        let _ = fs::remove_dir_all(root);
    }

    fn write_dummy_jpegs(dir: &Path, prefix: &str, count: usize) {
        fs::create_dir_all(dir).unwrap();
        let payload = [0xff, 0xd8, 0xff, 0xd9];
        for index in 0..count {
            fs::write(dir.join(format!("{prefix}_{index:04}.jpg")), payload).unwrap();
        }
    }

    #[test]
    fn rescan_finds_photos_added_after_the_first_scan() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "smartconnect-photos-rescan-{}-{nonce}",
            std::process::id()
        ));
        let camera = root.join("DCIM/Camera");
        write_dummy_jpegs(&camera, "IMG", 3);
        assert_eq!(scan_photos(&root).unwrap().len(), 3);

        write_dummy_jpegs(&camera, "NEW", 2);
        let rescanned = scan_photos(&root).unwrap();
        assert_eq!(rescanned.len(), 5);
        assert!(rescanned.iter().any(|item| item.name.starts_with("NEW_")));
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn tab_revisit_keeps_a_successful_cached_gallery() {
        assert!(keep_cached_gallery(24, false, false));
    }

    #[test]
    fn first_visit_empty_list_refresh_and_blocked_storage_show_scanning() {
        assert!(!keep_cached_gallery(0, false, false));
        assert!(!keep_cached_gallery(24, false, true));
        assert!(!keep_cached_gallery(24, true, false));
        assert!(!keep_cached_gallery(0, true, true));
    }

    #[test]
    fn background_rescan_keeps_the_current_page_when_it_still_exists() {
        assert_eq!(kept_page_index(2, 120), 2);
        assert_eq!(kept_page_index(2, 40), 0);
        assert_eq!(kept_page_index(0, 0), 0);
    }

    #[test]
    #[ignore]
    fn scan_photos_times_a_few_hundred_dummy_jpegs() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "smartconnect-photos-bench-{}-{nonce}",
            std::process::id()
        ));
        write_dummy_jpegs(&root.join("DCIM/Camera"), "IMG", 400);
        write_dummy_jpegs(&root.join("Pictures"), "PIC", 40);

        let warmup = scan_photos(&root).unwrap();
        assert_eq!(warmup.len(), 440);

        let mut samples = Vec::new();
        for _ in 0..7 {
            let started = std::time::Instant::now();
            let items = scan_photos(&root).unwrap();
            samples.push(started.elapsed());
            assert_eq!(items.len(), 440);
        }
        samples.sort();
        let median = samples[samples.len() / 2];
        println!(
            "scan_photos 440 dummy jpegs: median {median:?} over {} runs {samples:?}",
            samples.len()
        );
        let _ = fs::remove_dir_all(root);
    }
}
