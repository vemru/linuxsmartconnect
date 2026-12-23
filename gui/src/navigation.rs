//! One source of truth for page order, titles, sidebar selection and shortcuts.
use adw::prelude::*;
use gtk::gio;

pub struct Navigation {
    split: adw::OverlaySplitView,
    toggle: gtk::Button,
    search: gtk::Button,
    update_banner: adw::Banner,
}

impl Navigation {
    pub fn build(
        app: &adw::Application,
        content: &adw::ToastOverlay,
        views: &adw::ViewStack,
        device: &gtk::MenuButton,
    ) -> (Self, adw::ApplicationWindow) {
        let list = gtk::ListBox::builder()
            .css_classes(["navigation-sidebar"])
            .selection_mode(gtk::SelectionMode::Single)
            .build();
        let pages = views.pages();
        list.set_header_func(move |row, _| {
            let page = pages
                .item(row.index() as u32)
                .and_downcast::<adw::ViewStackPage>();
            let section = match page.and_then(|p| p.name()).as_deref() {
                Some("phone") => "Device",
                Some("files") => "Library",
                Some("diagnostics") => "System",
                _ => return,
            };
            let label = gtk::Label::builder()
                .label(section)
                .xalign(0.)
                .margin_start(12)
                .margin_top(if row.index() == 0 { 4 } else { 18 })
                .margin_bottom(6)
                .css_classes(["caption-heading", "dim-label"])
                .build();
            row.set_header(Some(&label));
        });
        let sidebar = adw::ToolbarView::new();
        let brand = adw::WindowTitle::new("Smart Connect", "");
        let top = adw::HeaderBar::builder().title_widget(&brand).build();
        sidebar.add_top_bar(&top);
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&list)
            .build();
        sidebar.set_content(Some(&scroll));
        let settings = gtk::Button::builder()
            .action_name("win.preferences")
            .tooltip_text("Desktop preferences (Ctrl+,)")
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("preferences-system-symbolic")
                    .label("Preferences")
                    .build(),
            )
            .css_classes(["flat"])
            .margin_start(10)
            .margin_end(10)
            .margin_top(8)
            .margin_bottom(10)
            .build();
        sidebar.add_bottom_bar(&settings);

        let title = adw::WindowTitle::new("Smart Connect", "");
        let header = adw::HeaderBar::builder().title_widget(&title).build();
        let toggle = gtk::Button::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text("Show pages")
            .build();
        let search_label = adw::ButtonContent::builder()
            .icon_name("system-search-symbolic")
            .label("Search actions")
            .build();
        let search = gtk::Button::builder()
            .child(&search_label)
            .tooltip_text("Search actions (Ctrl+K)")
            .action_name("win.palette")
            .build();
        header.pack_start(&toggle);
        header.pack_start(&search);
        header.pack_end(device);
        let update_banner = adw::Banner::builder()
            .button_label("View Update")
            .revealed(false)
            .build();
        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&header);
        toolbar.add_top_bar(&update_banner);
        toolbar.set_content(Some(content));
        let split = adw::OverlaySplitView::builder()
            .min_sidebar_width(192.)
            .max_sidebar_width(248.)
            .sidebar_width_fraction(0.23)
            .sidebar(&sidebar)
            .content(&toolbar)
            .build();
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("Smart Connect")
            .default_width(1000)
            .default_height(760)
            .width_request(360)
            .height_request(360)
            .content(&split)
            .build();

        let narrow = adw::Breakpoint::new(
            adw::BreakpointCondition::parse("max-width: 800sp").expect("valid breakpoint"),
        );
        narrow.add_setter(&split, "collapsed", Some(&true.to_value()));
        narrow.add_setter(&search_label, "label", Some(&"".to_value()));
        window.add_breakpoint(narrow);
        let weak = split.downgrade();
        toggle.connect_clicked(move |_| {
            if let Some(split) = weak.upgrade() {
                split.set_show_sidebar(true);
            }
        });
        let button = toggle.clone();
        let enabled = search.clone();
        split.connect_collapsed_notify(move |split| {
            button.set_visible(split.is_collapsed() && enabled.is_visible());
            split.set_show_sidebar(!split.is_collapsed() && enabled.is_visible());
        });

        let pages = views.pages();
        for index in 0..pages.n_items() {
            let page = pages
                .item(index)
                .and_downcast::<adw::ViewStackPage>()
                .unwrap();
            let name = page.name().unwrap();
            let row = gtk::ListBoxRow::builder()
                .tooltip_text(format!("{} (Ctrl+{})", page.title().unwrap(), index + 1))
                .build();
            let line = gtk::Box::builder()
                .spacing(12)
                .margin_top(9)
                .margin_bottom(9)
                .margin_start(10)
                .margin_end(10)
                .build();
            line.append(&gtk::Image::from_icon_name(
                page.icon_name().as_deref().unwrap_or_default(),
            ));
            line.append(&gtk::Label::new(page.title().as_deref()));
            row.set_child(Some(&line));
            list.append(&row);
            let action = format!("page-{}", index + 1);
            let stack = views.clone();
            let enabled = search.clone();
            bind(
                &window,
                app,
                &action,
                &format!("<Control>{}", index + 1),
                move || {
                    if enabled.is_visible() {
                        stack.set_visible_child_name(&name);
                    }
                },
            );
        }
        let weak = split.downgrade();
        let stack = views.clone();
        list.connect_row_activated(move |_, row| {
            let Some(split) = weak.upgrade() else { return };
            if let Some(page) = stack
                .pages()
                .item(row.index() as u32)
                .and_downcast::<adw::ViewStackPage>()
            {
                stack.set_visible_child(&page.child());
                if split.is_collapsed() {
                    split.set_show_sidebar(false);
                }
            }
        });
        let rows = list.downgrade();
        let sync = move |stack: &adw::ViewStack| {
            let Some(rows) = rows.upgrade() else { return };
            let pages = stack.pages();
            if let Some(index) = (0..pages.n_items()).find(|i| pages.is_selected(*i)) {
                rows.select_row(rows.row_at_index(index as i32).as_ref());
                let page = pages
                    .item(index)
                    .and_downcast::<adw::ViewStackPage>()
                    .unwrap();
                title.set_title(page.title().as_deref().unwrap_or_default());
            }
        };
        sync(views);
        views.connect_visible_child_name_notify(sync);
        (
            Self {
                split,
                toggle,
                search,
                update_banner,
            },
            window,
        )
    }

    pub fn set_update_banner(&self, version: Option<&str>) {
        match version {
            Some(ver) => {
                self.update_banner
                    .set_title(&format!("Smart Connect {ver} is available"));
                self.update_banner.set_revealed(true);
            }
            None => {
                self.update_banner.set_revealed(false);
            }
        }
    }

    pub fn connect_update_clicked(&self, on_click: impl Fn() + 'static) {
        self.update_banner.connect_button_clicked(move |_| {
            on_click();
        });
    }

    pub fn set_enabled(&self, on: bool) {
        self.search.set_visible(on);
        self.toggle.set_visible(on && self.split.is_collapsed());
        self.split.set_enable_show_gesture(on);
        self.split
            .set_show_sidebar(on && !self.split.is_collapsed());
    }
}

pub fn bind(
    window: &adw::ApplicationWindow,
    app: &adw::Application,
    name: &str,
    shortcut: &str,
    run: impl Fn() + 'static,
) {
    let action = gio::SimpleAction::new(name, None);
    action.connect_activate(move |_, _| run());
    window.add_action(&action);
    app.set_accels_for_action(&format!("win.{name}"), &[shortcut]);
}
