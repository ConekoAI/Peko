//! A window as a list of its controls (ADR-135 D1).
//!
//! Each system reads a window's accessibility tree into [`Node`]s, depth
//! first. This part is the same on every system: which kinds of node get
//! a reference, how a window is written out as text (the same shape as
//! `Browser`'s page), and how a control keeps its number across reads.

use std::any::Any;
use std::collections::HashMap;
use std::fmt::Debug;
use std::sync::Arc;
use std::time::Instant;

/// Nodes read from one window at most.
pub const MAX_NODES: usize = 2_000;

/// How deep a read shows: levels of nodes that are shown. Groups with
/// nothing of their own do not count, since web content nests dozens of
/// them.
pub const MAX_DEPTH: usize = 25;

/// How deep a read walks, groups included.
pub const MAX_WALK_DEPTH: usize = 100;

/// The longest a whole read takes before it stops and says so.
pub const READ_BUDGET: std::time::Duration = std::time::Duration::from_secs(5);

/// Characters of a label kept on a line.
const LABEL_CHARS: usize = 120;

/// Characters of a value kept on a line (a text area's text is longer than a
/// label).
const VALUE_CHARS: usize = 1_000;

/// Options of a list shown on its line.
const OPTIONS_SHOWN: usize = 30;

/// A control in an app, as the system knows it: an `AXUIElement` on macOS,
/// a UI Automation element on Windows. The desk keeps them to give each
/// control a number; only the platform that made one acts on it.
pub trait Element: Send + Sync + Debug {
    /// The same control as `other` (`CFEqual`; equal runtime ids).
    fn same(&self, other: &dyn Element) -> bool;
    /// A hash consistent with [`Element::same`], to find it quickly.
    fn key(&self) -> u64;
    fn as_any(&self) -> &dyn Any;
}

/// What a node is, in the words the peko reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Button,
    Link,
    /// A text field or text area.
    Field,
    Checkbox,
    Radio,
    Switch,
    /// A pop-up button, a combo box: one choice of several.
    List,
    /// A row of a table or an outline, an item of a list box.
    Row,
    Tab,
    MenuItem,
    Slider,
    Stepper,
    Heading,
    /// Text that cannot be acted on.
    Text,
    Image,
    /// Something in web content that answers a click (an element with a
    /// handler): shown with what is inside it.
    Clickable,
    /// A group, a pane, a scroll area: nothing of its own to show.
    Container,
}

impl Role {
    /// The role in the peko's words (`button`, `menu item`).
    #[must_use]
    pub fn word(self) -> &'static str {
        match self {
            Self::Button => "button",
            Self::Link => "link",
            Self::Field => "field",
            Self::Checkbox => "checkbox",
            Self::Radio => "radio",
            Self::Switch => "switch",
            Self::List => "list",
            Self::Row => "row",
            Self::Tab => "tab",
            Self::MenuItem => "menu item",
            Self::Slider => "slider",
            Self::Stepper => "stepper",
            Self::Heading => "heading",
            Self::Text => "text",
            Self::Image => "image",
            Self::Clickable => "clickable",
            Self::Container => "group",
        }
    }

    /// Whose inside is part of it: its text is its label, so it is not
    /// shown again (a button's title).
    fn closed(self) -> bool {
        matches!(
            self,
            Self::Button
                | Self::Link
                | Self::Field
                | Self::Checkbox
                | Self::Radio
                | Self::Switch
                | Self::List
                | Self::Tab
                | Self::MenuItem
                | Self::Slider
                | Self::Stepper
                | Self::Heading
        )
    }
}

/// What can be done to a node, as the system offers it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Abilities {
    /// `AXPress`; UI Automation `Invoke` or `Toggle`.
    pub press: bool,
    /// Selected by setting it selected (a row, a list item).
    pub select: bool,
    /// Its value can be set (`AXValue` settable; `Value` not read-only).
    pub set_value: bool,
    /// `AXConfirm`; `Invoke` on a field.
    pub confirm: bool,
    /// `AXScrollToVisible`; `ScrollItem`.
    pub scroll: bool,
    /// Opens to show its options (`ExpandCollapse`, a pop-up button).
    pub expand: bool,
}

impl Abilities {
    #[must_use]
    pub fn any(&self) -> bool {
        self.press || self.select || self.set_value || self.confirm || self.expand
    }
}

/// One node of a window's tree.
#[derive(Debug, Clone)]
pub struct Node {
    /// 0 for the window's direct children.
    pub depth: usize,
    pub role: Role,
    pub label: String,
    pub value: Option<String>,
    /// Checked, selected or on, where the node has such a state.
    pub checked: Option<bool>,
    pub selected: bool,
    pub enabled: bool,
    /// A password field: its value is never read.
    pub password: bool,
    /// Inside web content, whose accessibility layer may echo a write the
    /// page never took (D4).
    pub web: bool,
    /// A list's options, when the system lists them without opening it.
    pub options: Vec<String>,
    pub abilities: Abilities,
    pub element: Option<Arc<dyn Element>>,
}

impl Node {
    /// A node with nothing set: a container at `depth`.
    #[must_use]
    pub fn new(depth: usize, role: Role) -> Self {
        Self {
            depth,
            role,
            label: String::new(),
            value: None,
            checked: None,
            selected: false,
            enabled: true,
            password: false,
            web: false,
            options: Vec::new(),
            abilities: Abilities::default(),
            element: None,
        }
    }

    /// Whether the peko gets a number for it.
    #[must_use]
    pub fn actionable(&self) -> bool {
        self.element.is_some() && (self.abilities.any() || is_control_role(self.role))
    }
}

/// Roles shown with a number even when the system names no action for
/// them (a disabled button still says it is there).
fn is_control_role(role: Role) -> bool {
    !matches!(
        role,
        Role::Text | Role::Image | Role::Container | Role::Heading
    )
}

/// What a system read from a window.
#[derive(Debug, Clone, Default)]
pub struct Tree {
    pub nodes: Vec<Node>,
    /// False when the read stopped at a bound or a timeout: what is not
    /// shown may still be there.
    pub complete: bool,
    /// What the peko should know about this read (an app that has not
    /// built its list of controls yet).
    pub note: Option<String>,
}

// ─── Numbers that last (D1) ────────────────────────────────────────────

/// The controls a run numbered in one window.
#[derive(Debug, Default)]
pub struct Numbered {
    /// The window as this run was last shown it (ADR-137): an action's
    /// result can then say only what changed.
    pub last_text: Option<String>,
    next: u64,
    items: HashMap<u64, Vec<(u64, Arc<dyn Element>)>>,
    by_number: HashMap<u64, Arc<dyn Element>>,
    /// Each number's node as the latest read showed it.
    seen: HashMap<u64, Node>,
}

impl Numbered {
    /// The number of `element`: the one it was given before, or a new one.
    pub fn number(&mut self, element: &Arc<dyn Element>) -> u64 {
        let key = element.key();
        if let Some(found) = self
            .items
            .get(&key)
            .and_then(|list| list.iter().find(|(_, e)| e.same(element.as_ref())))
        {
            return found.0;
        }
        self.next += 1;
        let n = self.next;
        self.items
            .entry(key)
            .or_default()
            .push((n, Arc::clone(element)));
        self.by_number.insert(n, Arc::clone(element));
        n
    }

    #[must_use]
    pub fn get(&self, number: u64) -> Option<Arc<dyn Element>> {
        self.by_number.get(&number).cloned()
    }

    /// The node behind `number` as the latest read showed it.
    #[must_use]
    pub fn last_seen(&self, number: u64) -> Option<Node> {
        self.seen.get(&number).cloned()
    }

    /// Keep what a read showed of each number.
    pub fn remember(&mut self, shown: &HashMap<u64, Node>) {
        for (n, node) in shown {
            self.seen.insert(*n, node.clone());
        }
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.by_number.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.by_number.is_empty()
    }
}

/// The numbered controls of one run, per window.
#[derive(Debug, Default)]
pub struct RunControls {
    pub windows: HashMap<u64, Numbered>,
    pub touched: Option<Instant>,
}

// ─── The window as text (D1) ───────────────────────────────────────────

/// A read written out, and which numbered node each line came from.
#[derive(Debug, Clone, Default)]
pub struct Rendered {
    pub text: String,
    /// The node behind each number shown.
    pub shown: HashMap<u64, Node>,
}

/// Characters that only steer the direction of text: invisible, and in
/// the way of comparing it (a calculator's display carries them).
fn is_direction_mark(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// `s` on one line, without direction marks.
fn plain(s: &str) -> String {
    s.chars()
        .filter(|c| !is_direction_mark(*c))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// `s` on one line and at most `max` characters, for a message.
#[must_use]
pub fn cut(s: &str, max: usize) -> String {
    let clean = plain(s);
    if clean.chars().count() <= max {
        clean
    } else {
        let mut out: String = clean.chars().take(max).collect();
        out.push('…');
        out
    }
}

fn quoted(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "'"))
}

/// The line of a numbered control.
fn control_line(n: u64, node: &Node, label: &str) -> String {
    let mut line = format!("[{n}] {}", node.role.word());
    if node.password {
        line.push_str(" (password)");
    }
    if !label.is_empty() {
        line.push(' ');
        line.push_str(&quoted(&cut(label, LABEL_CHARS)));
    }
    match node.role {
        Role::Field | Role::List | Role::Slider | Role::Stepper => {
            if node.password {
                let filled = node.value.as_deref().is_some_and(|v| !v.is_empty());
                line.push_str(if filled { " = (filled)" } else { " = (empty)" });
            } else {
                match node
                    .value
                    .as_deref()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                {
                    Some(v) => {
                        line.push_str(" = ");
                        line.push_str(&quoted(&cut(v, VALUE_CHARS)));
                    }
                    None if node.role == Role::Field => line.push_str(" = (empty)"),
                    None => {}
                }
            }
            if node.role == Role::List && !node.options.is_empty() {
                let shown: Vec<String> = node
                    .options
                    .iter()
                    .take(OPTIONS_SHOWN)
                    .map(|o| cut(o, LABEL_CHARS))
                    .collect();
                line.push_str(" options: ");
                line.push_str(&shown.join(" | "));
            }
        }
        _ => {}
    }
    if let Some(checked) = node.checked {
        line.push_str(if checked {
            " (checked)"
        } else {
            " (not checked)"
        });
    }
    if node.selected {
        line.push_str(" (selected)");
    }
    if !node.enabled {
        line.push_str(" (disabled)");
    }
    line
}

/// The texts under node `i`, for a row or heading that has no label of
/// its own.
fn texts_under(nodes: &[Node], i: usize) -> String {
    let depth = nodes[i].depth;
    let mut parts = Vec::new();
    for node in nodes.iter().skip(i + 1) {
        if node.depth <= depth {
            break;
        }
        if matches!(node.role, Role::Text | Role::Heading) {
            let text = node
                .value
                .as_deref()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or(&node.label);
            if !text.trim().is_empty() {
                parts.push(text.trim().to_string());
            }
        } else if !node.label.trim().is_empty() && node.role != Role::Container {
            parts.push(node.label.trim().to_string());
        }
        if parts.join(" ").chars().count() > LABEL_CHARS {
            break;
        }
    }
    parts.join(" ")
}

/// Write the window out, numbering its controls in `numbered`.
pub fn render(tree: &Tree, numbered: &mut Numbered) -> Rendered {
    let nodes = &tree.nodes;
    let mut out: Vec<String> = Vec::new();
    let mut shown = HashMap::new();
    // Nodes deeper than this belong to a control already shown.
    let mut closed_at: Option<usize> = None;
    // Inside a row, only controls are shown: its text is its label.
    let mut row_at: Option<usize> = None;
    let mut last_text = String::new();
    for (i, node) in nodes.iter().enumerate() {
        if closed_at.is_some_and(|d| node.depth > d) {
            continue;
        }
        closed_at = None;
        if row_at.is_some_and(|d| node.depth <= d) {
            row_at = None;
        }
        let label = if node.label.trim().is_empty()
            && matches!(
                node.role,
                Role::Row | Role::Heading | Role::Button | Role::Link
            ) {
            texts_under(nodes, i)
        } else {
            node.label.clone()
        };
        // Web content puts click handlers on many plain regions; one that
        // has no label of its own gives the peko nothing to choose it by
        // (the text inside it is shown, and its controls numbered).
        let nameless_clickable = node.role == Role::Clickable && label.trim().is_empty();
        if node.actionable() && !nameless_clickable {
            let element = node.element.as_ref().expect("actionable nodes have one");
            let n = numbered.number(element);
            out.push(control_line(n, node, &label));
            shown.insert(n, node.clone());
            if node.role.closed() {
                closed_at = Some(node.depth);
            } else if node.role == Role::Row {
                row_at = Some(node.depth);
            }
            last_text.clear();
            continue;
        }
        if row_at.is_some() {
            continue;
        }
        let text = match node.role {
            Role::Heading => {
                closed_at = Some(node.depth);
                let text = cut(&label, LABEL_CHARS);
                (!text.is_empty()).then(|| format!("# {text}"))
            }
            Role::Text => {
                let text = node
                    .value
                    .as_deref()
                    .filter(|v| !v.trim().is_empty())
                    .unwrap_or(&node.label);
                let text = cut(text, VALUE_CHARS);
                (!text.is_empty()).then_some(text)
            }
            Role::Image => {
                let text = cut(&node.label, LABEL_CHARS);
                (!text.is_empty()).then(|| format!("(image: {text})"))
            }
            // A control the system offers no action for and no element
            // to act through: shown as what it says.
            Role::Container | Role::Clickable => None,
            _ => {
                let text = cut(&label, LABEL_CHARS);
                (!text.is_empty()).then(|| format!("{} {}", node.role.word(), quoted(&text)))
            }
        };
        if let Some(text) = text {
            // Systems often give a control's text twice (a label and the
            // static text inside it).
            if text != last_text {
                out.push(text.clone());
                last_text = text;
            }
        }
    }
    Rendered {
        text: out.join("\n"),
        shown,
    }
}

// ─── Acting on a control (D2) ──────────────────────────────────────────

/// What is done to a control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlAction {
    /// Press it: a button, a link, a checkbox, a tab, a row to select.
    Press,
    /// Put text in a field (or a number in a slider).
    SetValue(String),
    /// Choose the option of a list by its name.
    Choose(String),
    /// Confirm a field (`AXConfirm`; `Invoke`): what Enter does in it.
    Confirm,
    /// Scroll it into view.
    ScrollIntoView,
}

/// Why a control cannot be acted on without the screen: the peko may take
/// a screenshot and act at a point instead (D2). Platforms return it as an
/// error; the desk turns it into a refusal.
#[derive(Debug, Clone)]
pub struct NeedsScreen(pub String);

impl std::fmt::Display for NeedsScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NeedsScreen {}

/// What a control holds now, read back after an action (D4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlState {
    pub value: Option<String>,
    pub checked: Option<bool>,
    pub selected: bool,
}

// ─── What took effect (D4) ─────────────────────────────────────────────

/// Whether an action's effect was read back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Read back: the change is there.
    Confirmed,
    /// Delivered; nothing could be read back to prove it.
    Sent,
    /// Read back: nothing changed.
    Unchanged,
}

impl Effect {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Confirmed => "confirmed",
            Self::Sent => "sent",
            Self::Unchanged => "unchanged",
        }
    }
}

/// How an action reached the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// Through the control itself (D2).
    Control,
    /// At a point: a click, drag, scroll or move.
    Point,
    /// Keys: `type` by text, `key`.
    Keys,
    /// Bringing a window forward (`focus`).
    Window,
}

impl Route {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Control => "control",
            Self::Point => "point",
            Self::Keys => "keys",
            Self::Window => "window",
        }
    }
}

/// Whether an action took the screen (D3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenUse {
    Background,
    Foreground,
}

impl ScreenUse {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Background => "background",
            Self::Foreground => "foreground",
        }
    }
}

/// Whether two values say the same, ignoring case and spacing.
#[must_use]
pub fn same_text(a: &str, b: &str) -> bool {
    plain(a).to_lowercase() == plain(b).to_lowercase()
}

// ─── What changed (ADR-137) ────────────────────────────────────────────

/// A line's control number, when it shows a control (`[12] button …`).
fn line_number(line: &str) -> Option<u64> {
    line.strip_prefix('[')?.split_once(']')?.0.parse().ok()
}

/// What changed between two readings of a window, for an action's
/// result: the lines that are new or different (`+` / `~`), each under
/// the nearest heading above it, then the lines that went away (`-`).
/// Controls are matched by number, other lines by their text. `None` when
/// the whole window says it better: the change is more than half of it.
/// An empty string: nothing changed.
#[must_use]
pub fn changes(before: &str, after: &str) -> Option<String> {
    let numbered = |text: &str| -> HashMap<u64, String> {
        text.lines()
            .filter_map(|l| line_number(l).map(|n| (n, l.to_string())))
            .collect()
    };
    let (old, new) = (numbered(before), numbered(after));
    // Lines without a number, counted, so a repeated line is matched once.
    let mut old_text: HashMap<&str, usize> = HashMap::new();
    for line in before.lines().filter(|l| line_number(l).is_none()) {
        *old_text.entry(line).or_default() += 1;
    }
    let mut out: Vec<String> = Vec::new();
    let mut heading: Option<&str> = None;
    let mut heading_shown = false;
    for line in after.lines() {
        let is_heading = line.starts_with("# ");
        if is_heading {
            heading = Some(line);
            heading_shown = false;
        }
        let mark = match line_number(line) {
            Some(n) => match old.get(&n) {
                None => Some('+'),
                Some(was) if was != line => Some('~'),
                Some(_) => None,
            },
            None => match old_text.get_mut(line) {
                Some(count) if *count > 0 => {
                    *count -= 1;
                    None
                }
                _ => Some('+'),
            },
        };
        let Some(mark) = mark else {
            continue;
        };
        if !is_heading && !heading_shown {
            if let Some(h) = heading {
                out.push(h.to_string());
            }
        }
        heading_shown = true;
        out.push(format!("{mark} {line}"));
    }
    let mut gone: Vec<(u64, &String)> = old
        .iter()
        .filter(|(n, _)| !new.contains_key(n))
        .map(|(n, l)| (*n, l))
        .collect();
    gone.sort_by_key(|(n, _)| *n);
    out.extend(gone.into_iter().map(|(_, l)| format!("- {l}")));
    for line in before.lines().filter(|l| line_number(l).is_none()) {
        if let Some(count) = old_text.get_mut(line) {
            if *count > 0 {
                *count -= 1;
                out.push(format!("- {line}"));
            }
        }
    }
    let text = out.join("\n");
    (text.chars().count() * 2 <= after.chars().count().max(1)).then_some(text)
}

#[cfg(test)]
mod changes_tests {
    use super::changes;

    const FORM: &str = "# Shipping\n\
        [3] field \"Address\" = (empty)\n\
        [4] button \"Save\" (disabled)\n\
        # Billing\n\
        [7] field \"Card\" = (empty)\n\
        [8] button \"Save card\"\n\
        Total: 0\n\
        [9] link \"Terms\"\n\
        [10] link \"Privacy\"\n\
        [11] link \"Help\"\n\
        Total: 0\n\
        # Footer\n\
        [21] link \"About us\"\n[22] link \"Careers\"\n[23] link \"Press\"\n\
        [24] link \"Blog\"\n[25] link \"Contact\"\n[26] link \"Status\"\n\
        [27] link \"Security\"\n[28] link \"Cookies\"\n[29] link \"Accessibility\"";

    #[test]
    fn a_change_is_shown_under_its_heading_with_what_went_away_last() {
        let after = FORM
            .replace(
                "[3] field \"Address\" = (empty)",
                "[3] field \"Address\" = \"1 Main St\"",
            )
            .replace("[4] button \"Save\" (disabled)", "[4] button \"Save\"")
            .replace("[10] link \"Privacy\"\n", "")
            .replacen("Total: 0", "Total: 12", 1);
        assert_eq!(
            changes(FORM, &after).unwrap(),
            "# Shipping\n\
             ~ [3] field \"Address\" = \"1 Main St\"\n\
             ~ [4] button \"Save\"\n\
             # Billing\n\
             + Total: 12\n\
             - [10] link \"Privacy\"\n\
             - Total: 0"
        );
    }

    #[test]
    fn nothing_changed_is_empty_and_a_large_change_is_the_whole_window() {
        assert_eq!(changes(FORM, FORM).unwrap(), "");
        let replaced = "# Done\n[20] button \"Close\"\nAll saved.";
        assert_eq!(changes(FORM, replaced), None);
    }

    #[test]
    fn a_new_control_is_added_with_its_heading() {
        let after = format!("{FORM}\n# Dialog\n[12] button \"OK\"");
        assert_eq!(
            changes(FORM, &after).unwrap(),
            "+ # Dialog\n+ [12] button \"OK\""
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Id(u64);

    impl Element for Id {
        fn same(&self, other: &dyn Element) -> bool {
            other
                .as_any()
                .downcast_ref::<Self>()
                .is_some_and(|o| o.0 == self.0)
        }
        fn key(&self) -> u64 {
            self.0 % 3
        }
        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    fn el(id: u64) -> Option<Arc<dyn Element>> {
        Some(Arc::new(Id(id)))
    }

    fn node(depth: usize, role: Role, label: &str) -> Node {
        Node {
            label: label.into(),
            ..Node::new(depth, role)
        }
    }

    fn invoice() -> Tree {
        let mut add = node(1, Role::Button, "Add Row");
        add.element = el(10);
        add.abilities.press = true;
        let mut add_text = node(2, Role::Text, "");
        add_text.value = Some("Add Row".into());
        let mut customer = node(1, Role::Field, "Customer");
        customer.element = el(11);
        customer.value = Some("Ada Lovelace".into());
        customer.abilities.set_value = true;
        let mut pw = node(1, Role::Field, "Password");
        pw.element = el(12);
        pw.password = true;
        pw.value = Some("hunter2".into());
        pw.abilities.set_value = true;
        let mut paid = node(1, Role::Checkbox, "Paid");
        paid.element = el(13);
        paid.checked = Some(false);
        paid.abilities.press = true;
        let mut currency = node(1, Role::List, "Currency");
        currency.element = el(14);
        currency.value = Some("EUR".into());
        currency.options = vec!["EUR".into(), "USD".into()];
        currency.abilities.expand = true;
        let mut total = node(1, Role::Text, "");
        total.value = Some("Total: 1,240.00".into());
        let mut row = node(1, Role::Row, "");
        row.element = el(15);
        row.abilities.select = true;
        let mut cell = node(2, Role::Text, "");
        cell.value = Some("Invoice 2040".into());
        let mut send = node(1, Role::Button, "Send");
        send.element = el(16);
        send.enabled = false;
        Tree {
            nodes: vec![
                node(0, Role::Container, ""),
                node(1, Role::Heading, "Invoice 2041"),
                add,
                add_text,
                customer,
                pw,
                paid,
                currency,
                total,
                row,
                cell,
                send,
            ],
            complete: true,
            note: None,
        }
    }

    #[test]
    fn a_window_reads_like_a_page() {
        let mut numbered = Numbered::default();
        let r = render(&invoice(), &mut numbered);
        assert_eq!(
            r.text,
            "# Invoice 2041\n\
             [1] button \"Add Row\"\n\
             [2] field \"Customer\" = \"Ada Lovelace\"\n\
             [3] field (password) \"Password\" = (filled)\n\
             [4] checkbox \"Paid\" (not checked)\n\
             [5] list \"Currency\" = \"EUR\" options: EUR | USD\n\
             Total: 1,240.00\n\
             [6] row \"Invoice 2040\"\n\
             [7] button \"Send\" (disabled)"
        );
        assert!(!r.text.contains("hunter2"));
        assert_eq!(r.shown.len(), 7);
    }

    #[test]
    fn a_control_keeps_its_number_across_reads() {
        let mut numbered = Numbered::default();
        render(&invoice(), &mut numbered);
        // The window changes: a new control comes first, one goes.
        let mut tree = invoice();
        let mut new = node(1, Role::Button, "Undo");
        new.element = el(99);
        new.abilities.press = true;
        tree.nodes.insert(1, new);
        tree.nodes.retain(|n| n.label != "Customer");
        let r = render(&tree, &mut numbered);
        assert!(r.text.contains("[8] button \"Undo\""), "{}", r.text);
        assert!(r.text.contains("[4] checkbox \"Paid\""), "{}", r.text);
        assert!(!r.text.contains("[2]"));
        // A number from the first read still names its control.
        assert!(numbered.get(4).unwrap().same(&Id(13)));
    }

    #[test]
    fn values_compare_without_case_or_spacing() {
        assert!(same_text(" Ada  Lovelace", "ada lovelace"));
        assert!(same_text("\u{200E}42", "42"));
        assert!(!same_text("Ada", "Adam"));
    }
}
