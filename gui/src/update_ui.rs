//! GTK4/libadwaita dialog for checking, downloading, verifying, and installing app updates.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::prefs;
use crate::update::{
    self, AssetInfo, InstallKind, NativeManager, ReleaseInfo, UpdateError, UpdateProgress,
    UpdateStrategy, Version,
};

pub type RestartCallback = Rc<dyn Fn(PathBuf)>;
pub type BannerCallback = Rc<dyn Fn(Option<(ReleaseInfo, InstallKind)>)>;

pub struct UpdateDialog {
    dialog: adw::Dialog,
    parent: adw::ApplicationWindow,
    toasts: adw::ToastOverlay,
    body: gtk::Box,
    cancel: RefCell<Option<Arc<AtomicBool>>>,
    installing: Cell<bool>,
    pulsing: Cell<bool>,
    on_banner: BannerCallback,
    on_restart: RestartCallback,
    on_closed: Rc<dyn Fn()>,
}

impl UpdateDialog {
    pub fn open(
        parent: &adw::ApplicationWindow,
        toasts: &adw::ToastOverlay,
        cached: Option<(ReleaseInfo, InstallKind)>,
        on_banner: BannerCallback,
        on_restart: RestartCallback,
        on_closed: Rc<dyn Fn()>,
    ) -> Rc<Self> {
        let header = adw::HeaderBar::new();
        let body = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .margin_top(16)
            .margin_bottom(24)
            .margin_start(24)
            .margin_end(24)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .max_content_height(520)
            .child(&body)
            .build();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.set_content(Some(&scroller));

        let dialog = adw::Dialog::builder()
            .title("Software Update")
            .content_width(480)
            .child(&toolbar)
            .build();

        let ui = Rc::new(Self {
            dialog: dialog.clone(),
            parent: parent.clone(),
            toasts: toasts.clone(),
            body,
            cancel: RefCell::new(None),
            installing: Cell::new(false),
            pulsing: Cell::new(false),
            on_banner,
            on_restart,
            on_closed,
        });

        let weak = Rc::downgrade(&ui);
        dialog.connect_closed(move |_| {
            if let Some(u) = weak.upgrade() {
                u.pulsing.set(false);
                if let Some(flag) = u.cancel.borrow().as_ref() {
                    flag.store(true, Ordering::Relaxed);
                }
                (u.on_closed)();
            }
        });

        if let Some((release, kind)) = cached {
            if release.version > Version::current() {
                ui.show_available(release, kind, None, None);
            } else {
                ui.run_check();
            }
        } else {
            ui.run_check();
        }
        dialog.present(Some(parent));
        ui
    }

    fn clear_body(&self) {
        self.pulsing.set(false);
        while let Some(child) = self.body.first_child() {
            self.body.remove(&child);
        }
    }

    fn open_url(&self, url: &str) {
        gtk::UriLauncher::new(url).launch(Some(&self.parent), gio::Cancellable::NONE, |_| {});
    }

    fn toast(&self, msg: &str) {
        self.toasts.add_toast(adw::Toast::new(msg));
    }

    fn copy_text(&self, text: &str, button: &gtk::Button, label: &str) {
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(text);
            button.set_label("Copied");
            self.toast(label);
        }
    }

    fn run_check(self: &Rc<Self>) {
        self.installing.set(false);
        self.dialog.set_can_close(true);
        self.clear_body();

        let spinner = adw::Spinner::builder()
            .width_request(36)
            .height_request(36)
            .halign(gtk::Align::Center)
            .margin_top(24)
            .build();
        let label = gtk::Label::builder()
            .label("Checking GitHub Releases…")
            .css_classes(["dim-label"])
            .margin_bottom(24)
            .build();
        self.body.append(&spinner);
        self.body.append(&label);

        let include_pre = prefs::load().update.include_prereleases;
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let res = gio::spawn_blocking(move || {
                let kind = update::detect_install_kind();
                let rel = update::check_for_updates(include_pre);
                (kind, rel)
            })
            .await;
            let Some(u) = weak.upgrade() else { return };
            match res {
                Ok((kind, Ok(release))) => {
                    let mut p = prefs::load();
                    p.update.last_checked = update::now_secs();
                    let _ = prefs::save(&p);
                    if release.version > Version::current() {
                        (u.on_banner)(Some((release.clone(), kind.clone())));
                        u.show_available(release, kind, None, None);
                    } else {
                        (u.on_banner)(None);
                        u.show_up_to_date(kind);
                    }
                }
                Ok((_, Err(err))) => u.show_error(&err, None),
                Err(_) => u.show_error("Update check worker stopped unexpectedly.", None),
            }
        });
    }

    fn show_up_to_date(self: &Rc<Self>, kind: InstallKind) {
        self.clear_body();
        let status = adw::StatusPage::builder()
            .icon_name("object-select-symbolic")
            .title("You’re Up to Date")
            .description(format!(
                "Smart Connect {} is the latest version available.\nInstall type: {}",
                update::CURRENT_VERSION,
                kind.label()
            ))
            .build();
        let check_again = gtk::Button::builder()
            .label("Check Again")
            .css_classes(["pill"])
            .halign(gtk::Align::Center)
            .build();
        let close = gtk::Button::builder()
            .label("Close")
            .css_classes(["pill", "suggested-action"])
            .halign(gtk::Align::Center)
            .build();
        let buttons = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::Center)
            .build();
        buttons.append(&check_again);
        buttons.append(&close);
        status.set_child(Some(&buttons));
        self.body.append(&status);

        let weak = Rc::downgrade(self);
        check_again.connect_clicked(move |_| {
            if let Some(u) = weak.upgrade() {
                u.run_check();
            }
        });
        let dialog = self.dialog.clone();
        close.connect_clicked(move |_| {
            dialog.close();
        });
    }

    fn show_error(self: &Rc<Self>, message: &str, retry: Option<(ReleaseInfo, InstallKind)>) {
        self.installing.set(false);
        self.dialog.set_can_close(true);
        self.clear_body();

        let status = adw::StatusPage::builder()
            .icon_name("dialog-error-symbolic")
            .title("Update Failed")
            .build();
        let err_label = gtk::Label::builder()
            .label(message)
            .use_markup(false)
            .wrap(true)
            .selectable(true)
            .xalign(0.5)
            .max_width_chars(56)
            .css_classes(["error"])
            .build();
        let buttons = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::Center)
            .build();
        let retry_btn = gtk::Button::builder()
            .label("Try Again")
            .css_classes(["pill", "suggested-action"])
            .build();
        let page_btn = gtk::Button::builder()
            .label("Release Page")
            .css_classes(["pill"])
            .build();
        buttons.append(&retry_btn);
        buttons.append(&page_btn);

        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .halign(gtk::Align::Center)
            .build();
        content.append(&err_label);
        content.append(&buttons);
        status.set_child(Some(&content));
        self.body.append(&status);

        let page_url = retry
            .as_ref()
            .map(|(r, _)| r.page_url())
            .unwrap_or_else(|| update::RELEASES_PAGE_URL.to_owned());
        let weak = Rc::downgrade(self);
        retry_btn.connect_clicked(move |_| {
            if let Some(u) = weak.upgrade() {
                if let Some((rel, kind)) = retry.clone() {
                    u.show_available(rel, kind, None, None);
                } else {
                    u.run_check();
                }
            }
        });
        let weak = Rc::downgrade(self);
        page_btn.connect_clicked(move |_| {
            if let Some(u) = weak.upgrade() {
                u.open_url(&page_url);
            }
        });
    }

    fn show_available(
        self: &Rc<Self>,
        release: ReleaseInfo,
        kind: InstallKind,
        verified_pkg: Option<update::VerifiedPackage>,
        error: Option<String>,
    ) {
        self.installing.set(false);
        self.dialog.set_can_close(true);
        self.clear_body();

        let header_box = gtk::Box::builder().spacing(14).build();
        let icon = gtk::Image::builder()
            .icon_name("dev.smartconnect.Linux")
            .pixel_size(48)
            .valign(gtk::Align::Center)
            .build();
        let title_col = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .hexpand(true)
            .build();
        let title = gtk::Label::builder()
            .label(format!(
                "Smart Connect {} Available",
                release.version.display()
            ))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["title-3"])
            .build();
        let mut meta = format!(
            "{} → {}",
            update::CURRENT_VERSION,
            release.version.display()
        );
        if let Some(ref date) = release.published_date {
            meta.push_str(&format!(" · {date}"));
        }
        meta.push_str(&format!(" · {}", kind.label()));
        let subtitle = gtk::Label::builder()
            .label(meta)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label", "caption"])
            .build();
        title_col.append(&title);
        title_col.append(&subtitle);
        header_box.append(&icon);
        header_box.append(&title_col);
        self.body.append(&header_box);

        // Release notes (plain text, never interpreted as Pango markup).
        let notes_text = if release.notes.is_empty() {
            "No release notes were published for this version.".to_owned()
        } else {
            update::format_release_notes(&release.notes)
        };
        let notes_label = gtk::Label::builder()
            .label(notes_text)
            .use_markup(false)
            .wrap(true)
            .selectable(true)
            .xalign(0.0)
            .yalign(0.0)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(14)
            .margin_end(14)
            .build();
        let notes_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .min_content_height(120)
            .max_content_height(240)
            .css_classes(["card"])
            .child(&notes_label)
            .build();
        self.body.append(&notes_scroll);

        if let Some(err) = error {
            let err_label = gtk::Label::builder()
                .label(err)
                .use_markup(false)
                .wrap(true)
                .selectable(true)
                .xalign(0.0)
                .css_classes(["error"])
                .build();
            self.body.append(&err_label);
        }

        let strategy = kind.strategy(&release, std::env::consts::ARCH);
        let show_footer_release_link = !matches!(strategy, UpdateStrategy::ManualOnly { .. });
        match strategy {
            UpdateStrategy::AppImageInstall { asset } => {
                self.append_appimage_actions(&release, &kind, asset, None);
            }
            UpdateStrategy::AppImageReplace { asset, target } => {
                self.append_appimage_actions(&release, &kind, asset, Some(target));
            }
            UpdateStrategy::NativePackage { manager, asset } => {
                self.append_native_actions(&release, &kind, manager, asset, verified_pkg);
            }
            UpdateStrategy::ManualOnly {
                reason,
                copy_command,
            } => {
                let info = gtk::Label::builder()
                    .label(reason)
                    .use_markup(false)
                    .wrap(true)
                    .xalign(0.0)
                    .css_classes(["dim-label"])
                    .build();
                self.body.append(&info);
                let actions = gtk::Box::builder()
                    .spacing(10)
                    .halign(gtk::Align::Center)
                    .build();
                if let Some(cmd) = copy_command {
                    let copy_btn = gtk::Button::builder()
                        .label("Copy Update Command")
                        .css_classes(["pill", "suggested-action"])
                        .build();
                    let weak = Rc::downgrade(self);
                    copy_btn.connect_clicked(move |b| {
                        if let Some(u) = weak.upgrade() {
                            u.copy_text(&cmd, b, "Update command copied to clipboard");
                        }
                    });
                    actions.append(&copy_btn);
                }
                let page_btn = gtk::Button::builder()
                    .label("Open Release Page")
                    .css_classes(["pill"])
                    .build();
                let url = release.page_url();
                let weak = Rc::downgrade(self);
                page_btn.connect_clicked(move |_| {
                    if let Some(u) = weak.upgrade() {
                        u.open_url(&url);
                    }
                });
                actions.append(&page_btn);
                self.body.append(&actions);
            }
        }

        // Bottom row: Release Page (when not already shown above) + Skip This Version.
        let footer = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::Center)
            .build();
        if show_footer_release_link {
            let release_link = gtk::Button::builder()
                .label("Release Page")
                .css_classes(["flat"])
                .build();
            let url = release.page_url();
            let weak = Rc::downgrade(self);
            release_link.connect_clicked(move |_| {
                if let Some(u) = weak.upgrade() {
                    u.open_url(&url);
                }
            });
            footer.append(&release_link);
        }
        let skip_btn = gtk::Button::builder()
            .label("Skip This Version")
            .css_classes(["flat"])
            .build();
        let tag = release.version.tag();
        let weak = Rc::downgrade(self);
        skip_btn.connect_clicked(move |_| {
            if let Some(u) = weak.upgrade() {
                let mut p = prefs::load();
                p.update.skipped_version = tag.clone();
                if let Err(e) = prefs::save(&p) {
                    u.toast(&format!("Could not save preference: {e}"));
                    return;
                }
                (u.on_banner)(None);
                u.toast(&format!("Skipping {tag}"));
                u.dialog.close();
            }
        });
        footer.append(&skip_btn);
        self.body.append(&footer);
    }

    fn append_appimage_actions(
        self: &Rc<Self>,
        release: &ReleaseInfo,
        kind: &InstallKind,
        asset: AssetInfo,
        portable_target: Option<PathBuf>,
    ) {
        let size_note = asset
            .size
            .map(|s| format!(" ({})", update::format_bytes(s)))
            .unwrap_or_default();
        let note = gtk::Label::builder()
            .label(format!(
                "Downloads {}{size_note}, verifies its SHA-256 checksum, and installs it without requiring a password.",
                asset.name
            ))
            .use_markup(false)
            .wrap(true)
            .xalign(0.0)
            .css_classes(["dim-label", "caption"])
            .build();
        self.body.append(&note);

        let update_btn = gtk::Button::builder()
            .label("Update Now")
            .css_classes(["pill", "suggested-action"])
            .halign(gtk::Align::Center)
            .build();
        self.body.append(&update_btn);

        let weak = Rc::downgrade(self);
        let rel = release.clone();
        let kind = kind.clone();
        update_btn.connect_clicked(move |_| {
            if let Some(u) = weak.upgrade() {
                u.run_appimage_update(
                    rel.clone(),
                    kind.clone(),
                    asset.clone(),
                    portable_target.clone(),
                );
            }
        });
    }

    fn append_native_actions(
        self: &Rc<Self>,
        release: &ReleaseInfo,
        kind: &InstallKind,
        manager: NativeManager,
        asset: AssetInfo,
        verified_pkg: Option<update::VerifiedPackage>,
    ) {
        match verified_pkg {
            None => {
                let size_note = asset
                    .size
                    .map(|s| format!(" ({})", update::format_bytes(s)))
                    .unwrap_or_default();
                let note = gtk::Label::builder()
                    .label(format!(
                        "Downloads {}{size_note} and verifies its SHA-256 checksum before installing.",
                        asset.name
                    ))
                    .use_markup(false)
                    .wrap(true)
                    .xalign(0.0)
                    .css_classes(["dim-label", "caption"])
                    .build();
                self.body.append(&note);

                let dl_btn = gtk::Button::builder()
                    .label("Download & Verify")
                    .css_classes(["pill", "suggested-action"])
                    .halign(gtk::Align::Center)
                    .build();
                self.body.append(&dl_btn);

                let weak = Rc::downgrade(self);
                let rel = release.clone();
                let kind = kind.clone();
                dl_btn.connect_clicked(move |_| {
                    if let Some(u) = weak.upgrade() {
                        u.run_native_download(rel.clone(), kind.clone(), manager, asset.clone());
                    }
                });
            }
            Some(pkg_path) => {
                let cmd_text = pkg_path.install_command(manager);
                let ok_row = gtk::Box::builder().spacing(8).build();
                ok_row.append(
                    &gtk::Image::builder()
                        .icon_name("object-select-symbolic")
                        .css_classes(["success"])
                        .build(),
                );
                let ok_label = gtk::Label::builder()
                    .label(format!(
                        "Verified {} (SHA-256 OK)",
                        pkg_path
                            .path
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("package")
                    ))
                    .use_markup(false)
                    .wrap(true)
                    .xalign(0.0)
                    .tooltip_text(pkg_path.path.to_string_lossy().into_owned())
                    .build();
                ok_row.append(&ok_label);
                self.body.append(&ok_row);

                let can_install_gui = manager.can_pkexec() && update::has_polkit_agent();
                let actions = gtk::Box::builder()
                    .spacing(10)
                    .halign(gtk::Align::Center)
                    .build();
                if can_install_gui {
                    let install_btn = gtk::Button::builder()
                        .label("Install Update")
                        .css_classes(["pill", "suggested-action"])
                        .build();
                    let weak = Rc::downgrade(self);
                    let rel = release.clone();
                    let kind = kind.clone();
                    let pkg = pkg_path.clone();
                    install_btn.connect_clicked(move |_| {
                        if let Some(u) = weak.upgrade() {
                            u.run_native_install(rel.clone(), kind.clone(), manager, pkg.clone());
                        }
                    });
                    actions.append(&install_btn);
                }
                let copy_btn = gtk::Button::builder()
                    .label("Copy Install Command")
                    .css_classes(if can_install_gui {
                        vec!["pill"]
                    } else {
                        vec!["pill", "suggested-action"]
                    })
                    .build();
                let weak = Rc::downgrade(self);
                let cmd_clone = cmd_text.clone();
                copy_btn.connect_clicked(move |b| {
                    if let Some(u) = weak.upgrade() {
                        u.copy_text(&cmd_clone, b, "Install command copied to clipboard");
                    }
                });
                actions.append(&copy_btn);
                self.body.append(&actions);

                if !can_install_gui {
                    let hint = gtk::Label::builder()
                        .label(if manager == NativeManager::RpmOstree {
                            "Immutable desktop detected. Copy the command above and run it in a terminal, then reboot."
                        } else {
                            "No polkit authentication agent was detected. Copy the command above and run it in a terminal."
                        })
                        .use_markup(false)
                        .wrap(true)
                        .xalign(0.5)
                        .css_classes(["dim-label", "caption"])
                        .build();
                    self.body.append(&hint);
                }
            }
        }
    }

    fn show_progress(
        self: &Rc<Self>,
        heading: &str,
        cancelable: bool,
    ) -> (gtk::ProgressBar, gtk::Label, gtk::Button) {
        self.clear_body();
        self.dialog.set_can_close(false);
        let title = gtk::Label::builder()
            .label(heading)
            .css_classes(["title-3"])
            .margin_top(16)
            .build();
        let bar = gtk::ProgressBar::builder().hexpand(true).build();
        let status = gtk::Label::builder()
            .label("Preparing…")
            .css_classes(["dim-label", "caption"])
            .wrap(true)
            .build();
        let cancel_btn = gtk::Button::builder()
            .label("Cancel")
            .css_classes(["pill"])
            .halign(gtk::Align::Center)
            .visible(cancelable)
            .margin_bottom(16)
            .build();
        self.body.append(&title);
        self.body.append(&bar);
        self.body.append(&status);
        self.body.append(&cancel_btn);

        self.pulsing.set(true);
        let bar_weak = bar.downgrade();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local(Duration::from_millis(120), move || {
            let (Some(u), Some(b)) = (weak.upgrade(), bar_weak.upgrade()) else {
                return glib::ControlFlow::Break;
            };
            if !u.pulsing.get() {
                return glib::ControlFlow::Break;
            }
            b.pulse();
            glib::ControlFlow::Continue
        });

        (bar, status, cancel_btn)
    }

    fn update_progress_ui(&self, bar: &gtk::ProgressBar, status: &gtk::Label, p: &UpdateProgress) {
        match p {
            UpdateProgress::FetchingManifest => {
                self.pulsing.set(true);
                status.set_label("Fetching SHA256SUMS manifest…");
            }
            UpdateProgress::Downloading { downloaded, total } => match total {
                Some(tot) if *tot > 0 => {
                    self.pulsing.set(false);
                    let frac = (*downloaded as f64 / *tot as f64).clamp(0.0, 1.0);
                    bar.set_fraction(frac);
                    status.set_label(&format!(
                        "Downloading {} / {} ({:.0}%)",
                        update::format_bytes(*downloaded),
                        update::format_bytes(*tot),
                        frac * 100.0
                    ));
                }
                _ => {
                    self.pulsing.set(true);
                    status.set_label(&format!(
                        "Downloading {}…",
                        update::format_bytes(*downloaded)
                    ));
                }
            },
            UpdateProgress::Verifying => {
                self.pulsing.set(true);
                status.set_label("Verifying SHA-256 checksum…");
            }
            UpdateProgress::Installing => {
                self.pulsing.set(true);
                self.installing.set(true);
                self.dialog.set_can_close(false);
                status.set_label("Installing update…");
            }
        }
    }

    fn run_appimage_update(
        self: &Rc<Self>,
        release: ReleaseInfo,
        kind: InstallKind,
        asset: AssetInfo,
        portable_target: Option<PathBuf>,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        *self.cancel.borrow_mut() = Some(cancel.clone());
        let (bar, status, cancel_btn) =
            self.show_progress(&format!("Updating to {}", release.version.display()), true);
        let cancel_c = cancel.clone();
        cancel_btn.connect_clicked(move |b| {
            b.set_sensitive(false);
            cancel_c.store(true, Ordering::Relaxed);
        });

        let (ptx, prx) = async_channel::bounded::<UpdateProgress>(8);
        let weak_p = Rc::downgrade(self);
        let bar_c = bar.clone();
        let status_c = status.clone();
        let cancel_btn_c = cancel_btn.clone();
        glib::spawn_future_local(async move {
            while let Ok(progress) = prx.recv().await {
                let Some(u) = weak_p.upgrade() else { break };
                if u.cancel.borrow().is_none() {
                    break;
                }
                if matches!(progress, UpdateProgress::Installing) {
                    cancel_btn_c.set_visible(false);
                }
                u.update_progress_ui(&bar_c, &status_c, &progress);
            }
        });

        let version = release.version;
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let res = gio::spawn_blocking(move || {
                let emit = |p: UpdateProgress| {
                    let _ = ptx.send_blocking(p);
                };
                match portable_target {
                    Some(target) => {
                        update::replace_portable_appimage(version, &asset, &target, &cancel, &emit)
                    }
                    None => update::install_appimage_update(version, &asset, &cancel, &emit),
                }
            })
            .await;
            let Some(u) = weak.upgrade() else { return };
            u.cancel.borrow_mut().take();
            u.installing.set(false);
            u.dialog.set_can_close(true);
            match res {
                Ok(Ok(restart_target)) => {
                    (u.on_banner)(None);
                    u.show_restart_ready(version, restart_target);
                }
                Ok(Err(UpdateError::Cancelled)) => {
                    u.show_available(release, kind, None, Some("Download cancelled.".to_owned()));
                }
                Ok(Err(UpdateError::Message(msg))) => {
                    u.show_error(&msg, Some((release, kind)));
                }
                Err(_) => {
                    u.show_error("Update worker stopped unexpectedly.", Some((release, kind)))
                }
            }
        });
    }

    fn run_native_download(
        self: &Rc<Self>,
        release: ReleaseInfo,
        kind: InstallKind,
        _manager: NativeManager,
        asset: AssetInfo,
    ) {
        let cancel = Arc::new(AtomicBool::new(false));
        *self.cancel.borrow_mut() = Some(cancel.clone());
        let (bar, status, cancel_btn) =
            self.show_progress(&format!("Downloading {}", release.version.display()), true);
        let cancel_c = cancel.clone();
        cancel_btn.connect_clicked(move |b| {
            b.set_sensitive(false);
            cancel_c.store(true, Ordering::Relaxed);
        });

        let (ptx, prx) = async_channel::bounded::<UpdateProgress>(8);
        let weak_p = Rc::downgrade(self);
        let bar_c = bar.clone();
        let status_c = status.clone();
        glib::spawn_future_local(async move {
            while let Ok(progress) = prx.recv().await {
                let Some(u) = weak_p.upgrade() else { break };
                u.update_progress_ui(&bar_c, &status_c, &progress);
            }
        });

        let version = release.version;
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let res = gio::spawn_blocking(move || {
                let emit = |p: UpdateProgress| {
                    let _ = ptx.send_blocking(p);
                };
                update::download_verified_native_package(version, &asset, &cancel, &emit)
            })
            .await;
            let Some(u) = weak.upgrade() else { return };
            u.cancel.borrow_mut().take();
            match res {
                Ok(Ok(pkg_path)) => {
                    u.show_available(release, kind, Some(pkg_path), None);
                }
                Ok(Err(UpdateError::Cancelled)) => {
                    u.show_available(release, kind, None, Some("Download cancelled.".to_owned()));
                }
                Ok(Err(UpdateError::Message(msg))) => {
                    u.show_error(&msg, Some((release, kind)));
                }
                Err(_) => u.show_error(
                    "Download worker stopped unexpectedly.",
                    Some((release, kind)),
                ),
            }
        });
    }

    fn run_native_install(
        self: &Rc<Self>,
        release: ReleaseInfo,
        kind: InstallKind,
        manager: NativeManager,
        pkg_path: update::VerifiedPackage,
    ) {
        self.installing.set(true);
        let (_, status, _) =
            self.show_progress(&format!("Installing {}", release.version.display()), false);
        status.set_label("Waiting for administrator permission and installing package…");
        let pkg_c = pkg_path.clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let res =
                gio::spawn_blocking(move || update::install_native_package_pkexec(manager, &pkg_c))
                    .await;
            let Some(u) = weak.upgrade() else { return };
            u.installing.set(false);
            u.dialog.set_can_close(true);
            match res {
                Ok(Ok(())) => {
                    (u.on_banner)(None);
                    u.show_restart_ready(
                        release.version,
                        PathBuf::from("/usr/bin/smartconnect-gui"),
                    );
                }
                Ok(Err(msg)) => {
                    u.show_available(release, kind, Some(pkg_path), Some(msg));
                }
                Err(_) => u.show_available(
                    release,
                    kind,
                    Some(pkg_path),
                    Some("Installer worker stopped unexpectedly.".to_owned()),
                ),
            }
        });
    }

    fn show_restart_ready(self: &Rc<Self>, version: Version, restart_target: PathBuf) {
        self.clear_body();
        let status = adw::StatusPage::builder()
            .icon_name("object-select-symbolic")
            .title("Update Installed")
            .description(format!(
                "Smart Connect {} has been installed.\nRestart Smart Connect to finish switching to the new version.",
                version.display()
            ))
            .build();
        let restart_btn = gtk::Button::builder()
            .label("Restart Now")
            .css_classes(["pill", "suggested-action"])
            .build();
        let later_btn = gtk::Button::builder()
            .label("Later")
            .css_classes(["pill"])
            .build();
        let buttons = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::Center)
            .build();
        buttons.append(&later_btn);
        buttons.append(&restart_btn);
        status.set_child(Some(&buttons));
        self.body.append(&status);

        let weak = Rc::downgrade(self);
        restart_btn.connect_clicked(move |_| {
            if let Some(u) = weak.upgrade() {
                (u.on_restart)(restart_target.clone());
            }
        });
        let dialog = self.dialog.clone();
        later_btn.connect_clicked(move |_| {
            dialog.close();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn button(widget: &gtk::Widget, label: &str) -> Option<gtk::Button> {
        if let Some(b) = widget.downcast_ref::<gtk::Button>() {
            if b.label().as_deref() == Some(label) {
                return Some(b.clone());
            }
        }
        let mut child = widget.first_child();
        while let Some(c) = child {
            if let Some(b) = button(&c, label) {
                return Some(b);
            }
            child = c.next_sibling();
        }
        None
    }

    #[test]
    #[ignore = "run with tests/test_gui_update.sh in an isolated home and X server"]
    fn portable_dialog_rehearsal() {
        assert_eq!(std::env::var("SC_UPDATE_FIXTURE").as_deref(), Ok("yes"));
        adw::init().unwrap();
        let app = adw::Application::builder()
            .application_id("dev.smartconnect.UpdateTest")
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let window = adw::ApplicationWindow::new(&app);
        let overlay = adw::ToastOverlay::new();
        window.set_content(Some(&overlay));
        window.present();
        let ui = UpdateDialog::open(
            &window,
            &overlay,
            None,
            Rc::new(|_| {}),
            Rc::new(|path| update::spawn_delayed_restart(&path).unwrap()),
            Rc::new(|| {}),
        );
        let click = |name: &str| {
            let start = std::time::Instant::now();
            loop {
                if let Some(b) = button(ui.body.upcast_ref(), name) {
                    b.emit_clicked();
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(15), "missing {name}");
                glib::MainContext::default().iteration(false);
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        click("Update Now");
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let start = std::time::Instant::now();
        while !home.join("partial").exists() {
            assert!(start.elapsed() < Duration::from_secs(10));
            glib::MainContext::default().iteration(false);
            std::thread::sleep(Duration::from_millis(5));
        }
        click("Cancel");
        click("Update Now");
        click("Restart Now");
        assert!(ui.dialog.can_close());
    }
}
