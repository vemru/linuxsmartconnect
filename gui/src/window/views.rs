//! Construction of the device menu, phone overview and service and pairing views.
//! State changes and signal handlers belong to the window controller.
use super::{menu_item, DeviceMenu, DownPage, PairDialog, PhonePage, Stat};
use adw::prelude::*;

fn wallpaper_thumb(w: i32, h: i32) -> (gtk::Widget, gtk::Picture, gtk::Stack) {
    let picture = gtk::Picture::builder()
        .content_fit(gtk::ContentFit::Cover)
        .can_shrink(true)
        .width_request(w)
        .height_request(h)
        .css_classes(["wallpaper"])
        .overflow(gtk::Overflow::Hidden)
        .build();
    let placeholder = gtk::Image::builder()
        .icon_name("phone-symbolic")
        .pixel_size(40)
        .css_classes(["dim-label"])
        .build();
    let stack = gtk::Stack::new();
    stack.add_named(&placeholder, Some("placeholder"));
    stack.add_named(&picture, Some("picture"));
    let tall = adw::Clamp::builder()
        .orientation(gtk::Orientation::Vertical)
        .maximum_size(h)
        .tightening_threshold(h)
        .child(&stack)
        .build();
    let thumb = adw::Clamp::builder()
        .orientation(gtk::Orientation::Horizontal)
        .maximum_size(w)
        .tightening_threshold(w)
        .valign(gtk::Align::Center)
        .child(&tall)
        .build();
    (thumb.upcast(), picture, stack)
}

impl DeviceMenu {
    pub(super) fn build() -> Self {
        let dot = gtk::Image::builder()
            .icon_name("media-record-symbolic")
            .pixel_size(10)
            .css_classes(["dim-label"])
            .build();
        let label = gtk::Label::builder()
            .label("Smart Connect")
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .max_width_chars(18)
            .build();
        let arrow = gtk::Image::from_icon_name("pan-down-symbolic");
        let content = gtk::Box::builder().spacing(6).build();
        content.append(&dot);
        content.append(&label);
        content.append(&arrow);

        // Popover: the current device (name + "Wi-Fi · N%" + a check), then the actions.
        let menu_name = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let menu_sub = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["caption", "dim-label"])
            .build();
        let names = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .build();
        names.append(&menu_name);
        names.append(&menu_sub);
        let check = gtk::Image::builder()
            .icon_name("object-select-symbolic")
            .valign(gtk::Align::Center)
            .build();
        let device_row = gtk::Box::builder()
            .spacing(8)
            .margin_start(6)
            .margin_end(6)
            .margin_top(4)
            .margin_bottom(4)
            .build();
        device_row.append(&names);
        device_row.append(&check);

        let pair = menu_item("Pair new phone…");
        let prefs = menu_item("Preferences");
        let connect = menu_item("Disconnect");

        let pop_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .build();
        pop_box.append(&device_row);
        pop_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        pop_box.append(&pair);
        pop_box.append(&prefs);
        pop_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        pop_box.append(&connect);
        let popover = gtk::Popover::builder()
            .child(&pop_box)
            .width_request(240)
            .build();
        let button = gtk::MenuButton::builder()
            .child(&content)
            .popover(&popover)
            .build();
        Self {
            button,
            popover,
            dot,
            label,
            menu_name,
            menu_sub,
            check,
            pair,
            prefs,
            connect,
        }
    }
}

impl DownPage {
    pub(super) fn build() -> (Self, gtk::Widget) {
        let (thumb, wallpaper, wallpaper_stack) = wallpaper_thumb(48, 100);
        thumb.add_css_class("sc-dimmed");
        let name = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["heading"])
            .wrap(true)
            .build();
        let sub = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["dim-label"])
            .wrap(true)
            .build();
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .valign(gtk::Align::Center)
            .build();
        text.append(&name);
        text.append(&sub);
        let card = gtk::Box::builder()
            .spacing(12)
            .halign(gtk::Align::Center)
            .css_classes(["card", "sc-card"])
            .visible(false)
            .build();
        card.append(&thumb);
        card.append(&text);
        let start = gtk::Button::builder()
            .label("Start service")
            .css_classes(["pill", "suggested-action"])
            .halign(gtk::Align::Center)
            .build();
        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(24)
            .build();
        column.append(&card);
        column.append(&start);
        let page = adw::StatusPage::builder()
            .icon_name("network-offline-symbolic")
            .title("Smart Connect service isn't running")
            .description(
                "Start it to reach your phone. This window reconnects on its own once it is up.",
            )
            .child(&column)
            .build();
        (
            Self {
                card,
                wallpaper,
                wallpaper_stack,
                name,
                sub,
                start,
            },
            page.upcast(),
        )
    }
}

impl PhonePage {
    pub(super) fn build() -> (Self, gtk::Widget) {
        // ── Phone card (hero): thumbnail · name / state / inline stats · action ──
        let (thumb, wallpaper, wallpaper_stack) = wallpaper_thumb(60, 126);

        let name = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["title-2"])
            .wrap(true)
            .build();
        let subtitle = gtk::Label::builder()
            .xalign(0.0)
            .css_classes(["dim-label"])
            .wrap(true)
            .build();
        let (battery, wifi, cell, bluetooth) = (Stat::new(), Stat::new(), Stat::new(), Stat::new());
        // A FlowBox so the stats wrap instead of forcing a minimum width on a narrow window.
        let stats = gtk::FlowBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .min_children_per_line(1)
            .max_children_per_line(4)
            .column_spacing(16)
            .row_spacing(4)
            .halign(gtk::Align::Start)
            .margin_top(6)
            .build();
        for s in [&battery, &wifi, &cell, &bluetooth] {
            stats.append(&s.row);
            if let Some(cell) = s.row.parent() {
                cell.set_focusable(false);
            }
        }
        let info = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(2)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        info.append(&name);
        info.append(&subtitle);
        info.append(&stats);

        let mirror = gtk::Button::builder()
            .css_classes(["suggested-action"])
            .label("Mirror screen")
            .build();
        let connect_spinner = adw::Spinner::builder().visible(false).build();
        let connect_label = gtk::Label::new(Some("Connect"));
        let connect_box = gtk::Box::builder()
            .spacing(8)
            .halign(gtk::Align::Center)
            .build();
        connect_box.append(&connect_spinner);
        connect_box.append(&connect_label);
        let connect = gtk::Button::builder()
            .css_classes(["suggested-action"])
            .child(&connect_box)
            .visible(false)
            .build();
        let pair = gtk::Button::builder()
            .css_classes(["suggested-action"])
            .label("Pair a phone")
            .visible(false)
            .build();
        let actions = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(6)
            .valign(gtk::Align::Center)
            .build();
        actions.append(&mirror);
        actions.append(&connect);
        actions.append(&pair);

        let hero = gtk::Box::builder()
            .spacing(16)
            .valign(gtk::Align::Start)
            .css_classes(["card", "sc-card"])
            .build();
        hero.append(&thumb);
        hero.append(&info);
        actions.set_halign(gtk::Align::Start);
        actions.set_margin_top(8);
        info.append(&actions);

        // ── Cross Control (compact row directly below hero card) ───────────
        let tools = adw::PreferencesGroup::builder()
            .title("Quick actions")
            .build();
        let cross = adw::ActionRow::builder()
            .title("Cross Control")
            .subtitle("Share your keyboard, mouse or display")
            .activatable(true)
            .build();
        cross.add_prefix(&gtk::Image::from_icon_name("input-mouse-symbolic"));
        cross.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        tools.add(&cross);

        // ── Webcam (compact row for phone as a PC webcam) ───────────
        let webcam_row = adw::ActionRow::builder()
            .title("Phone as webcam")
            .subtitle("Use your phone's camera in video calls and desktop apps")
            .build();
        webcam_row.add_prefix(&gtk::Image::from_icon_name("camera-web-symbolic"));

        let webcam_flip_btn = gtk::Button::builder()
            .icon_name("camera-switch-symbolic")
            .tooltip_text("Switch front and back camera")
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        let webcam_torch_btn = gtk::Button::builder()
            .icon_name("weather-clear-symbolic")
            .tooltip_text("Toggle phone light (torch)")
            .css_classes(["flat"])
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        let webcam_start_btn = gtk::Button::builder()
            .label("Start webcam")
            .valign(gtk::Align::Center)
            .build();

        webcam_row.add_suffix(&webcam_flip_btn);
        webcam_row.add_suffix(&webcam_torch_btn);
        webcam_row.add_suffix(&webcam_start_btn);
        tools.add(&webcam_row);

        // ── Notifications ──
        let notif_title = gtk::Label::builder()
            .label("Notifications")
            .xalign(0.0)
            .hexpand(true)
            .css_classes(["heading"])
            .build();
        let clear_all = gtk::Button::builder()
            .label("Clear all")
            .css_classes(["flat"])
            .visible(false)
            .build();
        let notif_header = gtk::Box::builder().spacing(8).build();
        notif_header.append(&notif_title);
        notif_header.append(&clear_all);

        let muted = adw::ExpanderRow::builder().title("Muted apps").build();
        let muted_group = adw::PreferencesGroup::builder().visible(false).build();
        muted_group.add(&muted);

        let notif_list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .build();

        let notif_box = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(12)
            .build();
        notif_box.append(&muted_group);
        notif_box.append(&notif_list);

        let notif_empty = adw::StatusPage::builder()
            .icon_name("preferences-system-notifications-symbolic")
            .title("No notifications here yet")
            .description("Choose which apps to share in Smart Connect on your phone under Settings → Notifications → Allowed apps.")
            .vexpand(true)
            .build();

        let notif_disconnected = adw::StatusPage::builder()
            .icon_name("network-offline-symbolic")
            .title("Phone Disconnected")
            .description("Connect your phone to view and manage notifications.")
            .vexpand(true)
            .build();

        let notif_unpaired = adw::PreferencesGroup::new();
        for (icon, title, detail) in [
            (
                "network-wireless-symbolic",
                "Connect to Wi-Fi",
                "Use the same network on this computer and your phone.",
            ),
            (
                "computer-symbolic",
                "Show the pairing code",
                "Choose Pair a phone above to display a QR code.",
            ),
            (
                "camera-photo-symbolic",
                "Scan with Smart Connect",
                "On your phone, open Smart Connect, tap + and choose Scan QR code.",
            ),
        ] {
            let row = adw::ActionRow::builder()
                .title(title)
                .subtitle(detail)
                .build();
            row.add_prefix(&gtk::Image::from_icon_name(icon));
            notif_unpaired.add(&row);
        }

        let notif_stack = gtk::Stack::builder()
            .transition_type(gtk::StackTransitionType::Crossfade)
            .vexpand(true)
            .build();
        notif_stack.set_vhomogeneous(false);
        notif_stack.add_named(&notif_box, Some("list"));
        notif_stack.add_named(&notif_empty, Some("empty"));
        notif_stack.add_named(&notif_disconnected, Some("disconnected"));
        notif_stack.add_named(&notif_unpaired, Some("unpaired"));

        let notif_section = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .vexpand(true)
            .build();
        notif_section.append(&notif_header);
        notif_section.append(&notif_stack);

        let column = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(24)
            .margin_top(18)
            .margin_bottom(24)
            .margin_start(20)
            .margin_end(20)
            .vexpand(true)
            .build();
        column.append(&hero);
        column.append(&tools);
        column.append(&notif_section);

        let clamp = adw::Clamp::builder()
            .maximum_size(840)
            .tightening_threshold(640)
            .vexpand(true)
            .child(&column)
            .build();

        let page = Self {
            thumb,
            wallpaper,
            wallpaper_stack,
            name,
            subtitle,
            stats,
            battery,
            wifi,
            cell,
            bluetooth,
            mirror,
            connect,
            connect_spinner,
            connect_label,
            pair,
            tools,
            cross,
            webcam_row,
            webcam_start_btn,
            webcam_flip_btn,
            webcam_torch_btn,
            notif_title,
            clear_all,
            notif_stack,
            notif_list,
            muted_group,
            muted,
        };
        let scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&clamp)
            .vexpand(true)
            .build();
        (page, scroll.upcast())
    }
}

impl PairDialog {
    pub(super) fn build() -> Self {
        let qr = gtk::Picture::builder()
            .content_fit(gtk::ContentFit::Contain)
            .width_request(200)
            .height_request(200)
            .css_classes(["qr"])
            .build();
        let qr_box = gtk::Box::builder()
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .build();
        qr_box.append(&qr);

        let steps = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        for (i, text) in [
            "Open Smart Connect on your phone",
            "Tap + and choose “Scan QR code”",
            "Point the camera at this code",
        ]
        .iter()
        .enumerate()
        {
            let row = gtk::Box::builder().spacing(10).build();
            row.append(
                &gtk::Label::builder()
                    .label(format!("{}", i + 1))
                    .css_classes(["caption", "dim-label"])
                    .valign(gtk::Align::Start)
                    .build(),
            );
            row.append(
                &gtk::Label::builder()
                    .label(*text)
                    .xalign(0.0)
                    .wrap(true)
                    .build(),
            );
            steps.append(&row);
        }
        let spinner = adw::Spinner::new();
        let status = gtk::Label::builder()
            .label("Waiting for phone…")
            .xalign(0.0)
            .hexpand(true)
            .wrap(true)
            .css_classes(["dim-label"])
            .build();
        let status_row = gtk::Box::builder().spacing(8).margin_top(4).build();
        status_row.append(&spinner);
        status_row.append(&status);
        steps.append(&status_row);

        let top = gtk::Box::builder().spacing(18).build();
        top.append(&qr_box);
        top.append(&steps);
        let button = gtk::Button::builder()
            .label("New code")
            .halign(gtk::Align::End)
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(18)
            .margin_top(18)
            .margin_bottom(18)
            .margin_start(18)
            .margin_end(18)
            .build();
        content.append(&top);
        // Shown only when a firewall may drop the phone's connection (checked when the QR shows).
        let firewall = crate::setup::FirewallHint::build();
        content.append(&firewall.widget);
        content.append(&button);

        let toolbar = adw::ToolbarView::new();
        toolbar.add_top_bar(&adw::HeaderBar::new());
        toolbar.set_content(Some(&content));
        let dialog = adw::Dialog::builder()
            .title("Pair a new phone")
            .content_width(520)
            .child(&toolbar)
            .build();
        let fw = firewall.clone();
        dialog.connect_map(move |_| fw.check());
        Self {
            dialog,
            qr,
            qr_box,
            status,
            spinner,
            button,
            firewall,
        }
    }
}
