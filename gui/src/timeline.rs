//! Timeline Page (`smartconnect-gui`).
//! Displays searchable history of transfers, clips, notifications, and sessions.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::daemon::{self, TimelineItem};

/// Pause after the last Timeline search keystroke before reloading history.
const SEARCH_RELOAD_DELAY: Duration = Duration::from_millis(250);

pub struct TimelinePage {
    toasts: adw::ToastOverlay,
    search_entry: gtk::SearchEntry,
    kind_dropdown: gtk::DropDown,
    refresh_btn: gtk::Button,
    clear_btn: gtk::Button,
    list_box: gtk::ListBox,
    placeholder: gtk::Label,
    status_label: gtk::Label,
    current_kind: RefCell<Option<String>>,
    current_search: RefCell<String>,
    request_generation: Cell<u64>,
    search_debounce: RefCell<Option<glib::SourceId>>,
    search_reloads: RefCell<SearchReloadCoalescer>,
}

/// Coalesces a burst of Timeline search edits into one reload.
#[derive(Default)]
struct SearchReloadCoalescer {
    pending: bool,
    #[cfg(test)]
    reloads: usize,
}

impl SearchReloadCoalescer {
    fn search_changed(&mut self) {
        self.pending = true;
    }

    fn debounce_elapsed(&mut self) -> bool {
        if !self.pending {
            return false;
        }
        self.pending = false;
        #[cfg(test)]
        {
            self.reloads += 1;
        }
        true
    }

    fn immediate_reload(&mut self) {
        self.pending = false;
        #[cfg(test)]
        {
            self.reloads += 1;
        }
    }

    fn cancel_pending(&mut self) {
        self.pending = false;
    }

    #[cfg(test)]
    fn reloads(&self) -> usize {
        self.reloads
    }
}

fn should_clear_rows_on_reload_start(has_existing_rows: bool) -> bool {
    !has_existing_rows
}

fn is_current_request(current: u64, reply_generation: u64) -> bool {
    current == reply_generation
}

impl TimelinePage {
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
            .label("Recent activity")
            .xalign(0.0)
            .css_classes(["title-2"])
            .build();
        let status_label = gtk::Label::builder()
            .label("Search and filter your recent activity")
            .xalign(0.0)
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        title_box.append(&title);
        title_box.append(&status_label);
        header.append(&title_box);

        let clear_btn = gtk::Button::builder()
            .icon_name("edit-delete-symbolic")
            .tooltip_text("Clear Timeline History")
            .build();
        clear_btn.add_css_class("flat");
        let refresh_btn = gtk::Button::builder()
            .icon_name("view-refresh-symbolic")
            .tooltip_text("Refresh Timeline")
            .build();
        refresh_btn.add_css_class("flat");
        header.append(&clear_btn);
        header.append(&refresh_btn);
        root.append(&header);

        let filters = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(8)
            .build();
        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text("Search activity")
            .hexpand(true)
            .build();
        let kinds = [
            "All activity",
            "Files",
            "Clipboard",
            "Notifications",
            "Sessions",
        ];
        let kind_dropdown = gtk::DropDown::from_strings(&kinds);
        kind_dropdown.set_halign(gtk::Align::End);
        kind_dropdown.set_tooltip_text(Some("Filter activity type"));
        filters.append(&search_entry);
        filters.append(&kind_dropdown);
        root.append(&filters);

        let list_box = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .valign(gtk::Align::Start)
            .css_classes(["boxed-list"])
            .build();
        let placeholder = gtk::Label::builder()
            .label("Open the Timeline tab to load activity")
            .wrap(true)
            .margin_top(36)
            .margin_bottom(36)
            .margin_start(16)
            .margin_end(16)
            .css_classes(["dim-label"])
            .build();
        list_box.set_placeholder(Some(&placeholder));
        let scrolled = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .vexpand(true)
            .child(&list_box)
            .build();
        root.append(&scrolled);

        let page = Rc::new(Self {
            toasts: toasts.clone(),
            search_entry,
            kind_dropdown,
            refresh_btn,
            clear_btn,
            list_box,
            placeholder,
            status_label,
            current_kind: RefCell::new(None),
            current_search: RefCell::new(String::new()),
            request_generation: Cell::new(0),
            search_debounce: RefCell::new(None),
            search_reloads: RefCell::new(SearchReloadCoalescer::default()),
        });
        page.connect_signals();

        let clamp = adw::Clamp::builder()
            .maximum_size(1040)
            .tightening_threshold(720)
            .child(&root)
            .build();
        (page, clamp.upcast())
    }

    fn connect_signals(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.refresh_btn.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.reload_now();
            }
        });

        let weak = Rc::downgrade(self);
        self.clear_btn.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.confirm_clear();
            }
        });

        let weak = Rc::downgrade(self);
        self.search_entry.connect_search_changed(move |entry| {
            if let Some(page) = weak.upgrade() {
                *page.current_search.borrow_mut() = entry.text().to_string();
                page.schedule_search_reload();
            }
        });

        let weak = Rc::downgrade(self);
        self.kind_dropdown.connect_selected_notify(move |dropdown| {
            if let Some(page) = weak.upgrade() {
                *page.current_kind.borrow_mut() = kind_for_selection(dropdown.selected());
                page.reload_now();
            }
        });
    }

    /// The parent calls this when the Timeline tab is first opened and on later visits.
    pub fn reload(self: &Rc<Self>) {
        self.reload_now();
    }

    fn reload_now(self: &Rc<Self>) {
        self.cancel_search_debounce();
        self.search_reloads.borrow_mut().immediate_reload();
        self.start_reload();
    }

    fn schedule_search_reload(self: &Rc<Self>) {
        if !self.clear_btn.is_sensitive() {
            return;
        }
        self.search_reloads.borrow_mut().search_changed();
        self.cancel_search_timer();
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(SEARCH_RELOAD_DELAY, move || {
            if let Some(page) = weak.upgrade() {
                page.search_debounce.borrow_mut().take();
                if page.search_reloads.borrow_mut().debounce_elapsed() {
                    page.start_reload();
                }
            }
        });
        *self.search_debounce.borrow_mut() = Some(source);
    }

    fn cancel_search_timer(&self) {
        if let Some(source) = self.search_debounce.borrow_mut().take() {
            source.remove();
        }
    }

    fn cancel_search_debounce(&self) {
        self.cancel_search_timer();
        self.search_reloads.borrow_mut().cancel_pending();
    }

    fn start_reload(self: &Rc<Self>) {
        if !self.clear_btn.is_sensitive() {
            return;
        }
        let generation = self.request_generation.get().wrapping_add(1);
        self.request_generation.set(generation);
        self.refresh_btn.set_sensitive(false);
        self.placeholder.set_label("Loading timeline…");
        if should_clear_rows_on_reload_start(self.list_box.first_child().is_some()) {
            self.clear_rows();
        }
        self.status_label.set_label("Loading timeline…");

        let kind = self.current_kind.borrow().clone();
        let search = self.current_search.borrow().clone();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(move || {
                daemon::fetch_timeline(kind.as_deref(), Some(&search)).map(|mut items| {
                    // Older daemons ignore the kind field on searches.
                    items.retain(|item| matches_kind(kind.as_deref(), &item.kind));
                    items
                })
            })
            .await;

            if let Some(page) = weak.upgrade() {
                if !is_current_request(page.request_generation.get(), generation) {
                    return;
                }
                page.refresh_btn.set_sensitive(true);
                match result {
                    Ok(Ok(items)) => page.render_items(items),
                    Ok(Err(error)) => page.show_error(&format!("Could not load timeline: {error}")),
                    Err(_) => page.show_error("The timeline worker could not start."),
                }
            }
        });
    }

    fn confirm_clear(self: &Rc<Self>) {
        self.cancel_search_debounce();
        self.clear_btn.set_sensitive(false);
        let dialog = adw::AlertDialog::new(
            Some("Clear timeline history?"),
            Some("This permanently removes the activity history stored on this computer."),
        );
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("clear", "Clear History");
        dialog.set_response_appearance("clear", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");

        let weak = Rc::downgrade(self);
        let parent = self.list_box.clone();
        glib::spawn_future_local(async move {
            let response = dialog.choose_future(Some(&parent)).await;
            if let Some(page) = weak.upgrade() {
                if response.as_str() == "clear" {
                    page.clear_history_confirmed();
                } else {
                    page.clear_btn.set_sensitive(true);
                }
            }
        });
    }

    fn clear_history_confirmed(self: &Rc<Self>) {
        self.cancel_search_debounce();
        let generation = self.request_generation.get().wrapping_add(1);
        self.request_generation.set(generation);
        self.clear_btn.set_sensitive(false);
        self.refresh_btn.set_sensitive(false);
        self.placeholder.set_label("Clearing timeline history…");
        self.clear_rows();
        self.status_label.set_label("Clearing timeline history…");

        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            let result = gio::spawn_blocking(daemon::clear_timeline).await;
            if let Some(page) = weak.upgrade() {
                page.clear_btn.set_sensitive(true);
                match result {
                    Ok(Ok(())) => {
                        page.toast("Timeline history cleared");
                        page.reload();
                    }
                    Ok(Err(error)) => {
                        page.toast(&format!("Could not clear timeline: {error}"));
                        if is_current_request(page.request_generation.get(), generation) {
                            page.refresh_btn.set_sensitive(true);
                            page.show_error("Timeline history could not be cleared.");
                        }
                    }
                    Err(_) => {
                        page.toast("The timeline clear operation could not start");
                        if is_current_request(page.request_generation.get(), generation) {
                            page.refresh_btn.set_sensitive(true);
                            page.show_error("Timeline history could not be cleared.");
                        }
                    }
                }
            }
        });
    }

    fn render_items(&self, items: Vec<TimelineItem>) {
        self.clear_rows();
        let count = items.len();
        self.status_label.set_label(&format!(
            "{count} event{}",
            if count == 1 { "" } else { "s" }
        ));
        self.placeholder.set_label(if count == 0 {
            "No timeline events match these filters."
        } else {
            "No timeline events found"
        });

        for item in items {
            let row = adw::ActionRow::builder()
                .title(crate::markup::escape(&item.title))
                .subtitle(crate::markup::escape(&item.detail))
                .activatable(false)
                .build();

            let icon_name = match item.kind.as_str() {
                "file" => {
                    if item.direction == "outgoing" {
                        "document-send-symbolic"
                    } else {
                        "folder-download-symbolic"
                    }
                }
                "clipboard" => "edit-copy-symbolic",
                "notification" => "preferences-system-notifications-symbolic",
                "session" => "phone-symbolic",
                _ => "dialog-information-symbolic",
            };
            row.add_prefix(&gtk::Image::from_icon_name(icon_name));

            let time_badge = gtk::Label::builder()
                .label(format_ts(item.ts))
                .css_classes(["dim-label"])
                .build();
            time_badge.set_tooltip_text(Some(&format_absolute_ts(item.ts)));
            row.add_suffix(&time_badge);

            if let Some(path_str) = item.path {
                let open_btn = gtk::Button::builder()
                    .icon_name("document-open-symbolic")
                    .valign(gtk::Align::Center)
                    .tooltip_text("Open this file or folder")
                    .build();
                open_btn.add_css_class("flat");
                open_btn.connect_clicked(move |_| {
                    let path = path_str.clone();
                    glib::spawn_future_local(async move {
                        let _ = gio::spawn_blocking(move || {
                            let file = gio::File::for_path(path);
                            gio::AppInfo::launch_default_for_uri(
                                &file.uri(),
                                None::<&gio::AppLaunchContext>,
                            )
                        })
                        .await;
                    });
                });
                row.add_suffix(&open_btn);
            }
            self.list_box.append(&row);
        }
    }

    fn clear_rows(&self) {
        self.list_box.remove_all();
    }

    fn show_error(&self, message: &str) {
        self.clear_rows();
        self.placeholder.set_label(message);
        self.status_label.set_label("Timeline could not be loaded");
    }

    fn toast(&self, message: &str) {
        self.toasts.add_toast(adw::Toast::new(message));
    }
}

fn kind_for_selection(selection: u32) -> Option<String> {
    match selection {
        1 => Some("file".to_string()),
        2 => Some("clipboard".to_string()),
        3 => Some("notification".to_string()),
        4 => Some("session".to_string()),
        _ => None,
    }
}

fn matches_kind(filter: Option<&str>, item_kind: &str) -> bool {
    filter.is_none_or(|filter| filter == item_kind)
}

fn format_ts(ts: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    let diff = now.saturating_sub(ts);
    if diff < 60 {
        "Just now".to_string()
    } else if diff < 3600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86400 {
        format!("{}h ago", diff / 3600)
    } else {
        format!("{}d ago", diff / 86400)
    }
}

fn format_absolute_ts(ts: i64) -> String {
    glib::DateTime::from_unix_utc(ts)
        .and_then(|date_time| date_time.format("%Y-%m-%d %H:%M UTC"))
        .map(|formatted| formatted.to_string())
        .unwrap_or_else(|_| "Unknown time".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn dropdown_selection_maps_to_backend_kinds() {
        assert_eq!(kind_for_selection(0), None);
        assert_eq!(kind_for_selection(1).as_deref(), Some("file"));
        assert_eq!(kind_for_selection(2).as_deref(), Some("clipboard"));
        assert_eq!(kind_for_selection(3).as_deref(), Some("notification"));
        assert_eq!(kind_for_selection(4).as_deref(), Some("session"));
        assert_eq!(kind_for_selection(5), None);
    }

    #[test]
    fn active_kind_filter_is_applied_to_search_results() {
        assert!(matches_kind(None, "file"));
        assert!(matches_kind(Some("file"), "file"));
        assert!(!matches_kind(Some("file"), "clipboard"));
    }

    #[test]
    fn relative_time_is_safe_for_future_timestamps() {
        assert_eq!(format_ts(i64::MAX), "Just now");
    }

    #[test]
    fn search_reload_waits_about_250ms() {
        assert_eq!(SEARCH_RELOAD_DELAY, Duration::from_millis(250));
    }

    #[test]
    fn five_character_query_currently_needs_one_debounced_reload() {
        let mut coalescer = SearchReloadCoalescer::default();
        for _ in 0..5 {
            coalescer.search_changed();
        }
        assert!(coalescer.debounce_elapsed());
        assert_eq!(coalescer.reloads(), 1);
        assert!(!coalescer.debounce_elapsed());
        assert_eq!(coalescer.reloads(), 1);
    }

    #[test]
    fn kind_filter_refresh_and_tab_visit_reload_immediately_and_cancel_pending_search() {
        let mut coalescer = SearchReloadCoalescer::default();
        coalescer.search_changed();
        coalescer.search_changed();
        coalescer.immediate_reload();
        assert_eq!(coalescer.reloads(), 1);
        assert!(!coalescer.debounce_elapsed());
        assert_eq!(coalescer.reloads(), 1);
    }

    #[test]
    fn reload_keeps_existing_rows_visible_until_the_new_page_arrives() {
        assert!(!should_clear_rows_on_reload_start(true));
        assert!(should_clear_rows_on_reload_start(false));
    }

    #[test]
    fn stale_search_replies_cannot_overwrite_a_newer_generation() {
        assert!(!is_current_request(2, 1));
        assert!(is_current_request(2, 2));
    }
}
