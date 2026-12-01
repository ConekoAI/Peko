//! A window's controls through Accessibility (ADR-135 D1, D2, D5).
//!
//! - The tree: the window from the app's `AXWindows` by
//!   `_AXUIElementGetWindow`, then `AXChildren` depth first, each node's
//!   attributes fetched in one call (`AXUIElementCopyMultipleAttributeValues`),
//!   within the read's bounds and a one-second timeout per call into the
//!   app.
//! - Chromium shells (Electron) build their tree only when asked:
//!   `AXManualAccessibility` is set once per process. `AXEnhancedUserInterface`
//!   is never set: it changes how some apps animate and lay out.
//! - Actions: `AXPress` (or `AXPick`), `AXSelected` for a row, `AXValue`
//!   for a field, the items of a pop-up button's menu, `AXConfirm`,
//!   `AXScrollToVisible`. None of them raises a window, moves the pointer
//!   or changes keyboard focus.
//! - A control's window: its `AXWindow`, by `_AXUIElementGetWindow`.

use std::any::Any;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use core_foundation::array::CFArray;
use core_foundation::base::{CFType, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::number::CFNumber;
use core_foundation::string::CFString;

use super::{
    _AXUIElementGetWindow, ax_copy, ax_window_element, cfstr, AXUIElementCreateApplication,
    AXUIElementPerformAction, AXUIElementRef, AXUIElementSetAttributeValue,
    AXUIElementSetMessagingTimeout, CFArrayRef, CFStringRef, CFTypeRef, MacPlatform, Owned,
};
use crate::computer::controls::{
    Abilities, ControlAction, ControlState, Element, NeedsScreen, Node, Role, Tree, MAX_DEPTH,
    MAX_NODES, MAX_WALK_DEPTH, READ_BUDGET,
};
use crate::computer::WindowInfo;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXUIElementCopyMultipleAttributeValues(
        element: AXUIElementRef,
        attributes: CFArrayRef,
        options: u32,
        values: *mut CFArrayRef,
    ) -> i32;
    fn AXUIElementCopyActionNames(element: AXUIElementRef, names: *mut CFArrayRef) -> i32;
    fn AXUIElementIsAttributeSettable(
        element: AXUIElementRef,
        attribute: CFStringRef,
        settable: *mut u8,
    ) -> i32;
    fn AXValueGetTypeID() -> usize;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFHash(cf: CFTypeRef) -> usize;
    fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
}

/// `kAXErrorInvalidUIElement`: the element is gone.
const AX_INVALID_ELEMENT: i32 = -25202;
/// `kAXErrorActionUnsupported`.
const AX_ACTION_UNSUPPORTED: i32 = -25206;
/// `kAXErrorAttributeUnsupported`.
const AX_ATTRIBUTE_UNSUPPORTED: i32 = -25205;

/// The attributes read for each node, in this order.
const ATTRIBUTES: [&str; 9] = [
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXValue",
    "AXEnabled",
    "AXSelected",
    "AXChildren",
    "AXPlaceholderValue",
];

// ─── An element the desk can keep ──────────────────────────────────────

/// A retained `AXUIElementRef`. Accessibility elements may be used from
/// any thread.
pub struct AxElement(Owned);

unsafe impl Send for AxElement {}
unsafe impl Sync for AxElement {}

impl std::fmt::Debug for AxElement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "AxElement({:p})", self.0 .0)
    }
}

impl AxElement {
    /// Keep `el`, which the caller does not own.
    fn retain(el: AXUIElementRef) -> Self {
        unsafe { CFRetain(el.cast_const()) };
        Self(Owned(el.cast_const()))
    }

    fn ptr(&self) -> AXUIElementRef {
        self.0 .0.cast_mut()
    }
}

impl Element for AxElement {
    fn same(&self, other: &dyn Element) -> bool {
        other
            .as_any()
            .downcast_ref::<Self>()
            .is_some_and(|o| unsafe { CFEqual(self.0 .0, o.0 .0) } != 0)
    }

    fn key(&self) -> u64 {
        unsafe { CFHash(self.0 .0) as u64 }
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn ax(element: &dyn Element) -> Result<&AxElement> {
    element
        .as_any()
        .downcast_ref::<AxElement>()
        .ok_or_else(|| anyhow!("not a macOS control"))
}

// ─── Reading values ────────────────────────────────────────────────────

/// A value of the multiple-attribute read, or `None` where the app has
/// no such attribute (it answers with an `AXValue` of type error).
fn present(value: &CFType) -> Option<&CFType> {
    let is_error = unsafe { CFGetTypeID(value.as_CFTypeRef()) == AXValueGetTypeID() };
    (!is_error).then_some(value)
}

fn text_of(value: Option<&CFType>) -> Option<String> {
    let value = value?;
    if let Some(s) = value.downcast::<CFString>() {
        return Some(s.to_string());
    }
    if let Some(n) = value.downcast::<CFNumber>() {
        if let Some(i) = n.to_i64() {
            return Some(i.to_string());
        }
        return n.to_f64().map(|f| format!("{f}"));
    }
    value
        .downcast::<CFBoolean>()
        .map(|b| bool::from(b).to_string())
}

fn number_of(value: Option<&CFType>) -> Option<f64> {
    let value = value?;
    if let Some(n) = value.downcast::<CFNumber>() {
        return n.to_f64();
    }
    value
        .downcast::<CFBoolean>()
        .map(|b| if bool::from(b) { 1.0 } else { 0.0 })
}

fn bool_of(value: Option<&CFType>) -> Option<bool> {
    number_of(value).map(|n| n != 0.0)
}

/// The attributes of `el`, in [`ATTRIBUTES`] order (`None` where absent).
fn attributes(el: AXUIElementRef) -> Result<Vec<Option<CFType>>, i32> {
    let names: Vec<CFString> = ATTRIBUTES.iter().map(|a| cfstr(a)).collect();
    let names = CFArray::from_CFTypes(&names);
    let mut values: CFArrayRef = std::ptr::null();
    let err = unsafe {
        AXUIElementCopyMultipleAttributeValues(
            el,
            names.as_concrete_TypeRef().cast(),
            0,
            &mut values,
        )
    };
    if err != 0 || values.is_null() {
        return Err(if err == 0 { AX_INVALID_ELEMENT } else { err });
    }
    let values: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(values.cast()) };
    Ok(values
        .iter()
        .map(|v| present(&v).cloned())
        .chain(std::iter::repeat(None))
        .take(ATTRIBUTES.len())
        .collect())
}

fn action_names(el: AXUIElementRef) -> Vec<String> {
    let mut names: CFArrayRef = std::ptr::null();
    if unsafe { AXUIElementCopyActionNames(el, &mut names) } != 0 || names.is_null() {
        return Vec::new();
    }
    let names: CFArray<CFType> = unsafe { CFArray::wrap_under_create_rule(names.cast()) };
    names
        .iter()
        .filter_map(|n| n.downcast::<CFString>().map(|s| s.to_string()))
        .collect()
}

fn settable(el: AXUIElementRef, attribute: &str) -> bool {
    let name = cfstr(attribute);
    let mut yes = 0u8;
    let err =
        unsafe { AXUIElementIsAttributeSettable(el, name.as_concrete_TypeRef().cast(), &mut yes) };
    err == 0 && yes != 0
}

fn children_of(value: Option<&CFType>) -> Vec<AxElement> {
    let Some(value) = value.filter(|v| v.type_of() == <CFArray<CFType> as TCFType>::type_id())
    else {
        return Vec::new();
    };
    let array: CFArray<CFType> =
        unsafe { CFArray::wrap_under_get_rule(value.as_CFTypeRef().cast()) };
    array
        .iter()
        .map(|c| AxElement::retain(c.as_CFTypeRef().cast_mut()))
        .collect()
}

fn perform(el: AXUIElementRef, action: &str) -> i32 {
    let name = cfstr(action);
    unsafe { AXUIElementPerformAction(el, name.as_concrete_TypeRef().cast()) }
}

fn set_value(el: AXUIElementRef, attribute: &str, value: &CFType) -> i32 {
    let name = cfstr(attribute);
    unsafe {
        AXUIElementSetAttributeValue(el, name.as_concrete_TypeRef().cast(), value.as_CFTypeRef())
    }
}

// ─── Roles ─────────────────────────────────────────────────────────────

/// What a node is; `None` for what is never shown or entered (scroll
/// bars, the menu bar).
fn role_of(role: &str, subrole: &str, web: bool, presses: bool) -> Option<Role> {
    Some(match role {
        "AXButton" | "AXMenuButton" | "AXDisclosureTriangle" | "AXColorWell" => Role::Button,
        "AXPopUpButton" | "AXComboBox" => Role::List,
        "AXLink" => Role::Link,
        "AXTextField" | "AXTextArea" | "AXSearchField" | "AXDateField" | "AXTimeField" => {
            Role::Field
        }
        "AXCheckBox" if subrole == "AXSwitch" => Role::Switch,
        "AXCheckBox" => Role::Checkbox,
        "AXRadioButton" if subrole == "AXTabButton" => Role::Tab,
        "AXRadioButton" => Role::Radio,
        "AXMenuItem" | "AXMenuBarItem" => Role::MenuItem,
        "AXSlider" => Role::Slider,
        "AXIncrementor" | "AXStepper" => Role::Stepper,
        "AXRow" => Role::Row,
        "AXStaticText" => Role::Text,
        "AXHeading" => Role::Heading,
        "AXImage" => Role::Image,
        "AXScrollBar" | "AXValueIndicator" | "AXSplitter" | "AXGrowArea" | "AXMenuBar" => {
            return None
        }
        // In a page, something that answers a press (a `div` with a
        // handler) is shown with what is inside it.
        _ if web && presses => Role::Clickable,
        _ => Role::Container,
    })
}

/// The `AXChildren` of a pop-up button's open or closed menu: its items.
fn menu_items(el: AXUIElementRef) -> Vec<(String, AxElement)> {
    let mut items = Vec::new();
    let Ok(attrs) = attributes(el) else {
        return items;
    };
    for menu in children_of(attrs[7].as_ref()) {
        let Ok(menu_attrs) = attributes(menu.ptr()) else {
            continue;
        };
        if text_of(menu_attrs[0].as_ref()).as_deref() != Some("AXMenu") {
            continue;
        }
        for item in children_of(menu_attrs[7].as_ref()) {
            if let Ok(a) = attributes(item.ptr()) {
                if let Some(title) = text_of(a[2].as_ref()).filter(|t| !t.trim().is_empty()) {
                    items.push((title, item));
                }
            }
        }
    }
    items
}

// ─── The tree (D1) ─────────────────────────────────────────────────────

/// Processes whose tree was switched on (`AXManualAccessibility`).
fn switched_on() -> &'static Mutex<HashSet<u32>> {
    static ON: OnceLock<Mutex<HashSet<u32>>> = OnceLock::new();
    ON.get_or_init(Mutex::default)
}

/// Ask a Chromium shell to build its tree. Apps that are not one answer
/// "unsupported" and are left alone. `None` for those; `Some(first)` for a
/// Chromium shell, `first` when it was switched on just now.
fn switch_on(app: AXUIElementRef, pid: u32) -> Option<bool> {
    let yes = CFBoolean::true_value();
    let err = set_value(app, "AXManualAccessibility", &yes.as_CFType());
    if err == 0 {
        let first = switched_on()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(pid);
        if first {
            // It builds the tree a moment later.
            std::thread::sleep(Duration::from_millis(500));
        }
        Some(first)
    } else {
        if err != AX_ATTRIBUTE_UNSUPPORTED {
            tracing::debug!("computer: AXManualAccessibility for {pid}: {err}");
        }
        None
    }
}

/// What a Chromium shell's nearly empty window means. Checked live
/// (VS Code, macOS 26.5): such an app builds its tree on the first change
/// of the frontmost app after it was switched on, and not before; an app
/// switched on while it is not in front stays empty until it has been.
const NOT_BUILT_YET: &str = "This app (built on Chromium, like VS Code or Slack) lists its \
    controls only once it has been in front after Peko first read it. Bring it forward once \
    with `focus` (that takes the screen), then `read` it again: from then on it reads and works \
    from behind. Or use the screen.";

/// Below this many nodes a Chromium shell's window has nothing but its
/// own buttons.
const NEARLY_EMPTY: usize = 12;

impl MacPlatform {
    pub(super) fn ax_tree(window: &WindowInfo) -> Result<Tree> {
        let (mut tree, chromium) = Self::ax_tree_once(window)?;
        // An app switched on a moment ago may still be building its tree:
        // a window with little more than its own buttons is read again.
        if chromium == Some(true) && tree.nodes.len() < NEARLY_EMPTY {
            std::thread::sleep(Duration::from_secs(1));
            tree = Self::ax_tree_once(window)?.0;
        }
        if chromium.is_some() && tree.nodes.len() < NEARLY_EMPTY {
            tree.note = Some(NOT_BUILT_YET.to_string());
        }
        Ok(tree)
    }

    fn ax_tree_once(window: &WindowInfo) -> Result<(Tree, Option<bool>)> {
        Self::need_accessibility()?;
        let pid = i32::try_from(window.pid)?;
        let app = unsafe { AXUIElementCreateApplication(pid) };
        anyhow::ensure!(!app.is_null(), "no such app");
        let app = Owned(app.cast_const());
        unsafe { AXUIElementSetMessagingTimeout(app.0.cast_mut(), 1.0) };
        let chromium = switch_on(app.0.cast_mut(), window.pid);
        let Some(win) = ax_window_element(app.0.cast_mut(), window.id) else {
            bail!(
                "window {} of {} cannot be reached through Accessibility (it may be on another \
                 Space, or the app does not answer); nothing in it can be read or used without \
                 the screen",
                window.id,
                window.app
            );
        };
        let started = Instant::now();
        let mut nodes = Vec::new();
        let mut complete = true;
        // Depth first, in order: children are pushed last first.
        let root = AxElement(win);
        let mut stack: Vec<(AxElement, usize, usize, bool)> = Vec::new();
        if let Ok(attrs) = attributes(root.ptr()) {
            for child in children_of(attrs[7].as_ref()).into_iter().rev() {
                stack.push((child, 0, 0, false));
            }
        }
        while let Some((el, depth, walked, web)) = stack.pop() {
            if nodes.len() >= MAX_NODES || started.elapsed() >= READ_BUDGET {
                complete = false;
                break;
            }
            let Ok(attrs) = attributes(el.ptr()) else {
                continue;
            };
            let role_name = text_of(attrs[0].as_ref()).unwrap_or_default();
            let subrole = text_of(attrs[1].as_ref()).unwrap_or_default();
            let in_web = web || role_name == "AXWebArea";
            let actions = if matches!(role_name.as_str(), "AXStaticText" | "AXImage") {
                Vec::new()
            } else {
                action_names(el.ptr())
            };
            let presses = actions.iter().any(|a| a == "AXPress" || a == "AXPick");
            let Some(role) = role_of(&role_name, &subrole, web, presses) else {
                continue;
            };
            let children = children_of(attrs[7].as_ref());
            let node = Self::node(&el, role, depth, in_web, &attrs, &actions, &subrole);
            let keep = node.role != Role::Container || node.abilities.any();
            // A group with nothing of its own adds no level to what is
            // shown.
            let next = if keep { depth + 1 } else { depth };
            nodes.push(Node {
                element: keep.then(|| Arc::new(el) as Arc<dyn Element>),
                ..node
            });
            if next >= MAX_DEPTH || walked + 1 >= MAX_WALK_DEPTH {
                if !children.is_empty() {
                    complete = false;
                }
                continue;
            }
            for child in children.into_iter().rev() {
                stack.push((child, next, walked + 1, in_web));
            }
        }
        Ok((
            Tree {
                nodes,
                complete,
                note: None,
            },
            chromium,
        ))
    }

    fn node(
        el: &AxElement,
        role: Role,
        depth: usize,
        web: bool,
        attrs: &[Option<CFType>],
        actions: &[String],
        subrole: &str,
    ) -> Node {
        let title = text_of(attrs[2].as_ref()).unwrap_or_default();
        let description = text_of(attrs[3].as_ref()).unwrap_or_default();
        let password = subrole == "AXSecureTextField";
        let label = if !title.trim().is_empty() {
            title
        } else if !description.trim().is_empty() {
            description
        } else if role == Role::Field {
            text_of(attrs[8].as_ref()).unwrap_or_default()
        } else {
            // A window's own buttons carry no title, only a subrole.
            match subrole {
                "AXCloseButton" => "close window",
                "AXMinimizeButton" => "minimize window",
                "AXZoomButton" => "zoom window",
                "AXFullScreenButton" => "full screen",
                _ => "",
            }
            .to_string()
        };
        let raw_value = attrs[4].as_ref();
        let (value, checked, mut selected) = match role {
            Role::Checkbox | Role::Switch | Role::Radio => (None, bool_of(raw_value), false),
            Role::Tab => (None, None, bool_of(raw_value).unwrap_or(false)),
            // A password's value is never read: only whether it has one.
            Role::Field if password => (
                text_of(raw_value)
                    .filter(|v| !v.is_empty())
                    .map(|_| "•".to_string()),
                None,
                false,
            ),
            Role::Field | Role::List | Role::Slider | Role::Stepper | Role::Text => {
                (text_of(raw_value), None, false)
            }
            _ => (None, None, false),
        };
        if role == Role::Row {
            selected = bool_of(attrs[6].as_ref()).unwrap_or(false);
        }
        let has = |name: &str| actions.iter().any(|a| a == name);
        let value_settable = matches!(
            role,
            Role::Field | Role::List | Role::Slider | Role::Stepper
        ) && settable(el.ptr(), "AXValue");
        let abilities = Abilities {
            press: has("AXPress") || has("AXPick"),
            select: role == Role::Row && settable(el.ptr(), "AXSelected"),
            set_value: value_settable,
            confirm: has("AXConfirm"),
            scroll: has("AXScrollToVisible"),
            // A context menu (`AXShowMenu`) is offered on almost anything;
            // only a list opens to show its options.
            expand: role == Role::List && (has("AXShowMenu") || has("AXPress")),
        };
        let options = if role == Role::List {
            menu_items(el.ptr()).into_iter().map(|(t, _)| t).collect()
        } else {
            Vec::new()
        };
        Node {
            depth,
            role,
            label,
            value,
            checked,
            selected,
            enabled: bool_of(attrs[5].as_ref()).unwrap_or(true),
            password,
            web,
            options,
            abilities,
            element: None,
        }
    }

    // ─── Acting (D2) ───────────────────────────────────────────────

    pub(super) fn ax_act(element: &dyn Element, action: &ControlAction) -> Result<()> {
        Self::need_accessibility()?;
        let el = ax(element)?.ptr();
        let attrs = attributes(el).map_err(|e| gone_or(e, "read the control"))?;
        let role = text_of(attrs[0].as_ref()).unwrap_or_default();
        let actions = action_names(el);
        let has = |name: &str| actions.iter().any(|a| a == name);
        let refused = |what: &str| -> anyhow::Error {
            NeedsScreen(format!(
                "this {} offers no way to {what} without the screen",
                word(&role)
            ))
            .into()
        };
        match action {
            ControlAction::Press => {
                if has("AXPress") {
                    check(perform(el, "AXPress"), "press")
                } else if has("AXPick") {
                    check(perform(el, "AXPick"), "press")
                } else if role == "AXRow" && settable(el, "AXSelected") {
                    let yes = CFBoolean::true_value();
                    check(set_value(el, "AXSelected", &yes.as_CFType()), "select")
                } else {
                    Err(refused("press it"))
                }
            }
            ControlAction::SetValue(text) => {
                if !settable(el, "AXValue") {
                    return Err(refused("put text in it"));
                }
                let value: CFType = if matches!(role.as_str(), "AXSlider" | "AXIncrementor") {
                    let n: f64 = text
                        .trim()
                        .parse()
                        .map_err(|_| anyhow!("a {} takes a number, not \"{text}\"", word(&role)))?;
                    CFNumber::from(n).as_CFType()
                } else {
                    CFString::new(text).as_CFType()
                };
                check(set_value(el, "AXValue", &value), "put the text in")
            }
            ControlAction::Choose(name) => Self::choose(el, &role, name, &has),
            ControlAction::Confirm => {
                if has("AXConfirm") {
                    check(perform(el, "AXConfirm"), "submit")
                } else {
                    Err(refused("submit it"))
                }
            }
            ControlAction::ScrollIntoView => {
                if has("AXScrollToVisible") {
                    check(perform(el, "AXScrollToVisible"), "scroll to")
                } else {
                    Err(refused("scroll it into view"))
                }
            }
        }
    }

    /// Choose a list's option: a combo box takes it as its value; a pop-up
    /// button's menu item is pressed, opening the menu first when its
    /// items are not there until it opens.
    fn choose(
        el: AXUIElementRef,
        role: &str,
        name: &str,
        has: &dyn Fn(&str) -> bool,
    ) -> Result<()> {
        if role == "AXComboBox" && settable(el, "AXValue") {
            let value = CFString::new(name).as_CFType();
            return check(set_value(el, "AXValue", &value), "choose");
        }
        let pick = |items: &[(String, AxElement)]| {
            items
                .iter()
                .find(|(t, _)| crate::computer::controls::same_text(t, name))
                .map(|(_, item)| item.ptr())
        };
        let items = menu_items(el);
        if let Some(item) = pick(&items) {
            return check(perform(item, "AXPress"), "choose");
        }
        if !has("AXPress") {
            return Err(NeedsScreen(format!(
                "this {} offers no way to choose an option without the screen",
                word(role)
            ))
            .into());
        }
        // The menu's items appear once it is open.
        check(perform(el, "AXPress"), "open the list")?;
        std::thread::sleep(Duration::from_millis(250));
        let items = menu_items(el);
        if let Some(item) = pick(&items) {
            return check(perform(item, "AXPress"), "choose");
        }
        // Close the menu again, as it was.
        for menu in children_of(attributes(el).ok().as_ref().and_then(|a| a[7].as_ref())) {
            perform(menu.ptr(), "AXCancel");
        }
        let names: Vec<&str> = items.iter().map(|(t, _)| t.as_str()).collect();
        bail!(
            "the list has no option \"{name}\"{}",
            if names.is_empty() {
                String::new()
            } else {
                format!("; its options are: {}", names.join(" | "))
            }
        )
    }

    pub(super) fn ax_control_window(element: &dyn Element) -> Option<u64> {
        let el = ax(element).ok()?.ptr();
        let window = ax_copy(el, "AXWindow")?;
        let mut id = 0u32;
        (unsafe { _AXUIElementGetWindow(window.0.cast_mut(), &mut id) } == 0 && id != 0)
            .then_some(u64::from(id))
    }

    pub(super) fn ax_control_state(element: &dyn Element) -> Result<Option<ControlState>> {
        let el = ax(element)?.ptr();
        let attrs = match attributes(el) {
            Ok(a) => a,
            Err(AX_INVALID_ELEMENT) => return Ok(None),
            Err(e) => bail!("the app did not answer (Accessibility error {e})"),
        };
        let role = text_of(attrs[0].as_ref()).unwrap_or_default();
        let subrole = text_of(attrs[1].as_ref()).unwrap_or_default();
        let password = subrole == "AXSecureTextField";
        Ok(Some(ControlState {
            value: if password {
                None
            } else {
                text_of(attrs[4].as_ref())
            },
            checked: matches!(role.as_str(), "AXCheckBox" | "AXRadioButton")
                .then(|| bool_of(attrs[4].as_ref()))
                .flatten(),
            selected: bool_of(attrs[6].as_ref()).unwrap_or(false),
        }))
    }
}

/// A role in the peko's words, for messages.
fn word(role: &str) -> String {
    let w = role.trim_start_matches("AX");
    let mut out = String::new();
    for (i, c) in w.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push(' ');
        }
        out.extend(c.to_lowercase());
    }
    if out.is_empty() {
        "control".into()
    } else {
        out
    }
}

fn check(err: i32, what: &str) -> Result<()> {
    match err {
        0 => Ok(()),
        AX_ACTION_UNSUPPORTED | AX_ATTRIBUTE_UNSUPPORTED => {
            Err(NeedsScreen(format!("the app does not let it {what} without the screen")).into())
        }
        other => Err(gone_or(other, what)),
    }
}

fn gone_or(err: i32, what: &str) -> anyhow::Error {
    if err == AX_INVALID_ELEMENT {
        anyhow!("the control is gone; `read` the window again")
    } else {
        anyhow!("the app did not {what} (Accessibility error {err})")
    }
}
