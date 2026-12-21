//! Per-device Feature Settings page (`smartconnect-gui`).
//!
//! Provides switches for all 9 features:
//! - Sensitive features (`cross_control`, `storage_mount`, `folder_share`) default to OFF.
//! - Other features default to ON.
//!
//! Toggling a switch sends `feature.set` to the daemon and updates local capabilities.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::daemon::{self, DeviceFeatures};

pub struct SettingsPage {
    toasts: adw::ToastOverlay,
    current_device: RefCell<String>,
    updating_ui: Cell<bool>,
    revision: Cell<u64>,
    controls: gtk::Box,
    mirror_row: adw::SwitchRow,
    webcam_row: adw::SwitchRow,
    app_streaming_row: adw::SwitchRow,
    cross_control_row: adw::SwitchRow,
    phone_display_row: adw::SwitchRow,
    storage_mount_row: adw::SwitchRow,
    folder_share_row: adw::SwitchRow,
    clipboard_row: adw::SwitchRow,
    notifications_row: adw::SwitchRow,
}

impl SettingsPage {
    pub fn build(toasts: &adw::ToastOverlay) -> (Rc<Self>, gtk::Widget) {
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(16)
            .margin_top(16)
            .margin_bottom(16)
            .margin_start(16)
            .margin_end(16)
            .build();

        let header = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .build();

        let title = gtk::Label::builder()
            .label("Phone features")
            .xalign(0.0)
            .css_classes(["title-2"])
            .build();

        let subtitle = gtk::Label::builder()
            .label("Choose what this phone can share with your computer.")
            .wrap(true)
            .xalign(0.0)
            .css_classes(["dim-label"])
            .build();

        header.append(&title);
        header.append(&subtitle);
        root.append(&header);

        // PreferencesGroup titles are Pango markup; a bare '&' would be rejected and blank the title.
        let group = adw::PreferencesGroup::builder()
            .title("Connectivity &amp; Sync")
            .build();

        let clipboard_row = adw::SwitchRow::builder()
            .title("Clipboard Synchronization")
            .subtitle("Copy on one device and paste on the other")
            .active(true)
            .build();

        let notifications_row = adw::SwitchRow::builder()
            .title("Phone Notifications")
            .subtitle("Show notifications and quick replies on desktop")
            .active(true)
            .build();

        group.add(&clipboard_row);
        group.add(&notifications_row);
        root.append(&group);

        let group_media = adw::PreferencesGroup::builder()
            .title("Screen &amp; Video")
            .build();

        let mirror_row = adw::SwitchRow::builder()
            .title("Screen Mirroring")
            .subtitle("Stream phone screen into a PC desktop window")
            .active(true)
            .build();

        let webcam_row = adw::SwitchRow::builder()
            .title("Phone Webcam")
            .subtitle("Use the phone camera in video calls")
            .active(true)
            .build();

        let app_streaming_row = adw::SwitchRow::builder()
            .title("App Streaming")
            .subtitle("Stream and interact with individual Android apps")
            .active(true)
            .build();

        let phone_display_row = adw::SwitchRow::builder()
            .title("PC Screen on Phone")
            .subtitle("Extend or duplicate PC display onto phone")
            .active(true)
            .build();

        group_media.add(&mirror_row);
        group_media.add(&webcam_row);
        group_media.add(&app_streaming_row);
        group_media.add(&phone_display_row);
        root.append(&group_media);

        let group_sensitive = adw::PreferencesGroup::builder()
            .title("Input and file access")
            .description("Only enable these for a phone you trust.")
            .build();

        let cross_control_row = adw::SwitchRow::builder()
            .title("Cross Control")
            .subtitle("Move your pointer and keyboard between devices")
            .active(false)
            .build();

        let storage_mount_row = adw::SwitchRow::builder()
            .title("Phone Storage Mount")
            .subtitle("Browse the phone’s files on this computer")
            .active(false)
            .build();

        let folder_share_row = adw::SwitchRow::builder()
            .title("Folder Share")
            .subtitle("Let the phone access your selected folder")
            .active(false)
            .build();

        group_sensitive.add(&cross_control_row);
        group_sensitive.add(&storage_mount_row);
        group_sensitive.add(&folder_share_row);
        root.append(&group_sensitive);

        let clamp = adw::Clamp::builder()
            .maximum_size(780)
            .tightening_threshold(580)
            .child(&root)
            .build();
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&clamp)
            .build();

        let page = Rc::new(Self {
            toasts: toasts.clone(),
            current_device: RefCell::new("default".to_string()),
            updating_ui: Cell::new(false),
            revision: Cell::new(0),
            controls: root,
            mirror_row,
            webcam_row,
            app_streaming_row,
            cross_control_row,
            phone_display_row,
            storage_mount_row,
            folder_share_row,
            clipboard_row,
            notifications_row,
        });

        page.controls.set_sensitive(false);
        // Wire switches to daemon::set_feature
        page.wire_switch(&page.mirror_row, "mirror");
        page.wire_switch(&page.webcam_row, "webcam");
        page.wire_switch(&page.app_streaming_row, "app_streaming");
        page.wire_switch(&page.cross_control_row, "cross_control");
        page.wire_switch(&page.phone_display_row, "phone_display");
        page.wire_switch(&page.storage_mount_row, "storage_mount");
        page.wire_switch(&page.folder_share_row, "folder_share");
        page.wire_switch(&page.clipboard_row, "clipboard");
        page.wire_switch(&page.notifications_row, "notifications");

        (page, scroller.upcast())
    }

    fn wire_switch(self: &Rc<Self>, row: &adw::SwitchRow, feature: &'static str) {
        let weak = Rc::downgrade(self);
        row.connect_active_notify(move |row| {
            let Some(page) = weak.upgrade() else { return };
            if page.updating_ui.get() {
                return;
            }
            let active = row.is_active();
            let device = page.current_device.borrow().clone();
            let revision = page.begin_request();
            let weak = weak.clone();
            let row = row.clone();
            glib::spawn_future_local(async move {
                let result =
                    gio::spawn_blocking(move || daemon::set_feature(&device, feature, active))
                        .await
                        .unwrap_or_else(|_| Err("Settings worker stopped".into()));
                let Some(page) = weak.upgrade() else { return };
                if page.revision.get() != revision {
                    return;
                }
                if let Err(error) = result {
                    // A failed save must not send a second, opposite command.
                    page.updating_ui.set(true);
                    row.set_active(!active);
                    page.updating_ui.set(false);
                    page.toasts
                        .add_toast(adw::Toast::new(&format!("Could not save setting: {error}")));
                }
                page.controls.set_sensitive(true);
            });
        });
    }

    /// Invalidate replies for a previous phone, including after a rapid switch back.
    fn begin_request(&self) -> u64 {
        let next = self.revision.get().wrapping_add(1);
        self.revision.set(next);
        self.controls.set_sensitive(false);
        next
    }

    pub fn set_device(&self, device_id: Option<&str>) -> bool {
        let dev = device_id.unwrap_or("default");
        if *self.current_device.borrow() == dev {
            return false;
        }
        self.current_device.replace(dev.into());
        self.begin_request();
        true
    }

    pub fn load_features(self: &Rc<Self>) {
        let dev = self.current_device.borrow().clone();
        let revision = self.begin_request();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || daemon::fetch_features(&dev))
                .await
                .unwrap_or_else(|_| Err("Settings worker stopped".into()));
            let Some(page) = weak.upgrade() else { return };
            if page.revision.get() != revision {
                return;
            }
            match result {
                Ok(features) => {
                    page.apply_features(&features);
                    page.controls.set_sensitive(true);
                }
                Err(error) => page.toasts.add_toast(adw::Toast::new(&format!(
                    "Could not load settings: {error}"
                ))),
            }
        });
    }

    fn apply_features(&self, feats: &DeviceFeatures) {
        self.updating_ui.set(true);
        self.mirror_row.set_active(feats.mirror);
        self.webcam_row.set_active(feats.webcam);
        self.app_streaming_row.set_active(feats.app_streaming);
        self.cross_control_row.set_active(feats.cross_control);
        self.phone_display_row.set_active(feats.phone_display);
        self.storage_mount_row.set_active(feats.storage_mount);
        self.folder_share_row.set_active(feats.folder_share);
        self.clipboard_row.set_active(feats.clipboard);
        self.notifications_row.set_active(feats.notifications);
        self.updating_ui.set(false);
    }
}
