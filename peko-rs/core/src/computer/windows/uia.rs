//! A window's controls through UI Automation (ADR-135 D1, D2, D5).
//!
//! - The tree: `ElementFromHandle`, then the control view, one cached
//!   round trip per node (`GetFirstChildElementBuildCache` /
//!   `GetNextSiblingElementBuildCache` with the properties and patterns
//!   the read needs), within the read's bounds.
//! - A control keeps its number by its `RuntimeId`.
//! - Actions: `Invoke`, `Toggle`, `SelectionItem.Select`,
//!   `ExpandCollapse`, `Value.SetValue` (`RangeValue` for sliders),
//!   `ScrollItem.ScrollIntoView`. None of them brings a window forward or
//!   moves the pointer.
//! - A control's window: the nearest ancestor with a window handle, then
//!   its root (`GetAncestor(GA_ROOT)`).
//! - Calls are made on the MTA the process holds ([`super::keep_mta`]);
//!   UI Automation's objects may be used from any thread in it.

use std::any::Any;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::OnceLock;
use std::time::Instant;

use anyhow::{anyhow, bail, Result};
use windows::core::BSTR;
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER, SAFEARRAY};
use windows::Win32::System::Ole::SafeArrayDestroy;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, ExpandCollapseState_Collapsed, IUIAutomation, IUIAutomationCacheRequest,
    IUIAutomationElement, IUIAutomationExpandCollapsePattern, IUIAutomationInvokePattern,
    IUIAutomationRangeValuePattern, IUIAutomationScrollItemPattern,
    IUIAutomationSelectionItemPattern, IUIAutomationTogglePattern, IUIAutomationTreeWalker,
    IUIAutomationValuePattern, ToggleState_Off, ToggleState_On, TreeScope_Element,
    UIA_ButtonControlTypeId, UIA_CheckBoxControlTypeId, UIA_ComboBoxControlTypeId,
    UIA_ControlTypePropertyId, UIA_CustomControlTypeId, UIA_DataItemControlTypeId,
    UIA_DocumentControlTypeId, UIA_EditControlTypeId, UIA_ExpandCollapsePatternId,
    UIA_FrameworkIdPropertyId, UIA_HeaderItemControlTypeId, UIA_HyperlinkControlTypeId,
    UIA_ImageControlTypeId, UIA_InvokePatternId, UIA_IsEnabledPropertyId, UIA_IsPasswordPropertyId,
    UIA_ListItemControlTypeId, UIA_MenuBarControlTypeId, UIA_MenuItemControlTypeId,
    UIA_NamePropertyId, UIA_NativeWindowHandlePropertyId, UIA_RadioButtonControlTypeId,
    UIA_RangeValuePatternId, UIA_RuntimeIdPropertyId, UIA_ScrollBarControlTypeId,
    UIA_ScrollItemPatternId, UIA_SelectionItemIsSelectedPropertyId, UIA_SelectionItemPatternId,
    UIA_SeparatorControlTypeId, UIA_SliderControlTypeId, UIA_SpinnerControlTypeId,
    UIA_SplitButtonControlTypeId, UIA_TabItemControlTypeId, UIA_TextControlTypeId,
    UIA_ThumbControlTypeId, UIA_TitleBarControlTypeId, UIA_TogglePatternId,
    UIA_ToggleToggleStatePropertyId, UIA_TreeItemControlTypeId, UIA_ValueIsReadOnlyPropertyId,
    UIA_ValuePatternId, UIA_ValueValuePropertyId, UIA_CONTROLTYPE_ID,
};
use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GA_ROOT};

use super::{hwnd, hwnd_id, keep_mta, WindowsPlatform};
use crate::computer::controls::{
    same_text, Abilities, ControlAction, ControlState, Element, NeedsScreen, Node, Role, Tree,
    MAX_DEPTH, MAX_NODES, MAX_WALK_DEPTH, READ_BUDGET,
};
use crate::computer::WindowInfo;

/// `UIA_E_ELEMENTNOTAVAILABLE`: the element is gone.
const ELEMENT_GONE: i32 = 0x8004_0201_u32 as i32;

// ─── The automation object ─────────────────────────────────────────────

struct Automation(IUIAutomation);
// UI Automation's client objects live in the MTA, which the process holds
// for its whole life; they may be called from any of its threads.
unsafe impl Send for Automation {}
unsafe impl Sync for Automation {}

fn automation() -> Result<&'static IUIAutomation> {
    static UIA: OnceLock<Result<Automation, String>> = OnceLock::new();
    keep_mta()?;
    UIA.get_or_init(|| {
        unsafe { CoCreateInstance::<_, IUIAutomation>(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
            .map(Automation)
            .map_err(|e| format!("UI Automation is not available: {e}"))
    })
    .as_ref()
    .map(|a| &a.0)
    .map_err(|e| anyhow!("{e}"))
}

// ─── An element the desk can keep ──────────────────────────────────────

/// A UI Automation element and its runtime id (what makes two elements
/// the same control).
pub struct UiaElement {
    element: IUIAutomationElement,
    id: Vec<i32>,
}

unsafe impl Send for UiaElement {}
unsafe impl Sync for UiaElement {}

impl std::fmt::Debug for UiaElement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "UiaElement({:?})", self.id)
    }
}

impl Element for UiaElement {
    fn same(&self, other: &dyn Element) -> bool {
        other
            .as_any()
            .downcast_ref::<Self>()
            .is_some_and(|o| !self.id.is_empty() && o.id == self.id)
    }

    fn key(&self) -> u64 {
        let mut h = DefaultHasher::new();
        self.id.hash(&mut h);
        h.finish()
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

fn uia(element: &dyn Element) -> Result<&UiaElement> {
    element
        .as_any()
        .downcast_ref::<UiaElement>()
        .ok_or_else(|| anyhow!("not a Windows control"))
}

/// The element's runtime id, read from the array UI Automation returns.
fn runtime_id(element: &IUIAutomationElement) -> Vec<i32> {
    let Ok(array) = (unsafe { element.GetRuntimeId() }) else {
        return Vec::new();
    };
    if array.is_null() {
        return Vec::new();
    }
    let id = unsafe {
        let sa: &SAFEARRAY = &*array;
        let count = if sa.cDims == 1 {
            sa.rgsabound[0].cElements as usize
        } else {
            0
        };
        if sa.pvData.is_null() || sa.cbElements as usize != std::mem::size_of::<i32>() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(sa.pvData.cast::<i32>(), count).to_vec()
        }
    };
    let _ = unsafe { SafeArrayDestroy(array) };
    id
}

// ─── Reading (D1) ──────────────────────────────────────────────────────

fn cache_request(uia: &IUIAutomation) -> Result<IUIAutomationCacheRequest> {
    let cache = unsafe { uia.CreateCacheRequest() }?;
    for property in [
        UIA_NamePropertyId,
        UIA_ControlTypePropertyId,
        UIA_IsEnabledPropertyId,
        UIA_IsPasswordPropertyId,
        UIA_FrameworkIdPropertyId,
        UIA_RuntimeIdPropertyId,
        UIA_NativeWindowHandlePropertyId,
        UIA_ValueValuePropertyId,
        UIA_ValueIsReadOnlyPropertyId,
        UIA_ToggleToggleStatePropertyId,
        UIA_SelectionItemIsSelectedPropertyId,
    ] {
        unsafe { cache.AddProperty(property) }?;
    }
    for pattern in [
        UIA_InvokePatternId,
        UIA_TogglePatternId,
        UIA_SelectionItemPatternId,
        UIA_ValuePatternId,
        UIA_RangeValuePatternId,
        UIA_ExpandCollapsePatternId,
        UIA_ScrollItemPatternId,
    ] {
        unsafe { cache.AddPattern(pattern) }?;
    }
    unsafe { cache.SetTreeScope(TreeScope_Element) }?;
    Ok(cache)
}

/// The children of `element` in the control view, each with its cache.
fn children(
    walker: &IUIAutomationTreeWalker,
    cache: &IUIAutomationCacheRequest,
    element: &IUIAutomationElement,
) -> Vec<IUIAutomationElement> {
    let mut out = Vec::new();
    let Ok(mut child) = (unsafe { walker.GetFirstChildElementBuildCache(element, cache) }) else {
        return out;
    };
    loop {
        let next = unsafe { walker.GetNextSiblingElementBuildCache(&child, cache) };
        out.push(child);
        match next {
            Ok(n) => child = n,
            Err(_) => break,
        }
        if out.len() > MAX_NODES {
            break;
        }
    }
    out
}

/// What a node is; `None` for what is never shown or entered.
fn role_of(kind: UIA_CONTROLTYPE_ID, has_value: bool, presses: bool, web: bool) -> Option<Role> {
    Some(match kind {
        k if k == UIA_ButtonControlTypeId
            || k == UIA_SplitButtonControlTypeId
            || k == UIA_HeaderItemControlTypeId =>
        {
            Role::Button
        }
        k if k == UIA_CheckBoxControlTypeId => Role::Checkbox,
        k if k == UIA_ComboBoxControlTypeId => Role::List,
        k if k == UIA_EditControlTypeId => Role::Field,
        // A rich edit (Notepad's text) is a document with a value; a web
        // page is a document without one.
        k if k == UIA_DocumentControlTypeId && has_value && !web => Role::Field,
        k if k == UIA_HyperlinkControlTypeId => Role::Link,
        k if k == UIA_ImageControlTypeId => Role::Image,
        k if k == UIA_ListItemControlTypeId
            || k == UIA_DataItemControlTypeId
            || k == UIA_TreeItemControlTypeId =>
        {
            Role::Row
        }
        k if k == UIA_MenuItemControlTypeId => Role::MenuItem,
        k if k == UIA_RadioButtonControlTypeId => Role::Radio,
        k if k == UIA_SliderControlTypeId => Role::Slider,
        k if k == UIA_SpinnerControlTypeId => Role::Stepper,
        k if k == UIA_TabItemControlTypeId => Role::Tab,
        k if k == UIA_TextControlTypeId => Role::Text,
        k if k == UIA_ScrollBarControlTypeId
            || k == UIA_ThumbControlTypeId
            || k == UIA_TitleBarControlTypeId
            || k == UIA_MenuBarControlTypeId
            || k == UIA_SeparatorControlTypeId =>
        {
            return None
        }
        k if k == UIA_CustomControlTypeId && presses => Role::Clickable,
        _ if web && presses => Role::Clickable,
        _ => Role::Container,
    })
}

fn has<T: windows::core::Interface>(
    el: &IUIAutomationElement,
    id: windows::Win32::UI::Accessibility::UIA_PATTERN_ID,
) -> Option<T> {
    unsafe { el.GetCachedPatternAs::<T>(id) }.ok()
}

fn bstr(b: windows::core::Result<BSTR>) -> String {
    b.map(|s| s.display().to_string()).unwrap_or_default()
}

/// One node from its cached properties.
fn node(
    el: &IUIAutomationElement,
    depth: usize,
    web: bool,
    child_names: &[String],
) -> Option<(Node, bool)> {
    let kind = unsafe { el.CachedControlType() }.ok()?;
    let framework = bstr(unsafe { el.CachedFrameworkId() });
    let in_web = web || framework.eq_ignore_ascii_case("Chrome");
    let invoke = has::<IUIAutomationInvokePattern>(el, UIA_InvokePatternId).is_some();
    let toggle = has::<IUIAutomationTogglePattern>(el, UIA_TogglePatternId);
    let selection = has::<IUIAutomationSelectionItemPattern>(el, UIA_SelectionItemPatternId);
    let value = has::<IUIAutomationValuePattern>(el, UIA_ValuePatternId);
    let range = has::<IUIAutomationRangeValuePattern>(el, UIA_RangeValuePatternId).is_some();
    let expand =
        has::<IUIAutomationExpandCollapsePattern>(el, UIA_ExpandCollapsePatternId).is_some();
    let scroll = has::<IUIAutomationScrollItemPattern>(el, UIA_ScrollItemPatternId).is_some();
    let presses = invoke || toggle.is_some();
    let role = role_of(kind, value.is_some(), presses, in_web)?;
    let password = unsafe { el.CachedIsPassword() }.is_ok_and(|b| b.as_bool());
    let read_only = value
        .as_ref()
        .is_none_or(|v| unsafe { v.CachedIsReadOnly() }.is_ok_and(|b| b.as_bool()));
    let text = value
        .as_ref()
        .filter(|_| !password)
        .map(|v| bstr(unsafe { v.CachedValue() }));
    let checked = toggle.as_ref().and_then(|t| {
        let state = unsafe { t.CachedToggleState() }.ok()?;
        Some(state == ToggleState_On || (state != ToggleState_Off && state.0 != 0))
    });
    let selected = selection
        .as_ref()
        .is_some_and(|s| unsafe { s.CachedIsSelected() }.is_ok_and(|b| b.as_bool()));
    let name = bstr(unsafe { el.CachedName() });
    let (label, value_text) = match role {
        Role::Text => (String::new(), Some(name)),
        Role::Field if password => (
            name,
            // Only whether it holds something.
            value
                .as_ref()
                .and_then(|v| unsafe { v.CachedValue() }.ok())
                .filter(|v| !v.is_empty())
                .map(|_| "•".to_string()),
        ),
        _ => (name, text),
    };
    let abilities = Abilities {
        press: presses || (selection.is_some() && matches!(role, Role::Radio | Role::Tab)),
        select: selection.is_some() && role == Role::Row,
        set_value: (value.is_some() && !read_only) || (range && role == Role::Slider),
        confirm: invoke && role == Role::Field,
        scroll,
        expand: expand && role == Role::List,
    };
    let enabled = unsafe { el.CachedIsEnabled() }.map_or(true, |b| b.as_bool());
    let node = Node {
        depth,
        role,
        label,
        value: value_text,
        checked: if matches!(role, Role::Checkbox | Role::Switch | Role::Radio) {
            checked.or(Some(selected))
        } else {
            None
        },
        selected: selected && matches!(role, Role::Row | Role::Tab),
        enabled,
        password,
        web: in_web,
        options: if role == Role::List {
            child_names.to_vec()
        } else {
            Vec::new()
        },
        abilities,
        element: None,
    };
    let enters_web = in_web || (kind == UIA_DocumentControlTypeId && !node.abilities.set_value);
    Some((node, enters_web))
}

impl WindowsPlatform {
    pub(super) fn uia_tree(window: &WindowInfo) -> Result<Tree> {
        let uia = automation()?;
        let root = unsafe { uia.ElementFromHandle(hwnd(window.id)) }.map_err(|e| {
            anyhow!(
                "window {} cannot be read through UI Automation: {e}",
                window.id
            )
        })?;
        let walker = unsafe { uia.ControlViewWalker() }?;
        let cache = cache_request(uia)?;
        let started = Instant::now();
        let mut nodes = Vec::new();
        let mut complete = true;
        let mut stack: Vec<(IUIAutomationElement, usize, usize, bool)> =
            children(&walker, &cache, &root)
                .into_iter()
                .rev()
                .map(|c| (c, 0, 0, false))
                .collect();
        while let Some((el, depth, walked, web)) = stack.pop() {
            if nodes.len() >= MAX_NODES || started.elapsed() >= READ_BUDGET {
                complete = false;
                break;
            }
            let kids = if depth + 1 < MAX_DEPTH && walked + 1 < MAX_WALK_DEPTH {
                children(&walker, &cache, &el)
            } else {
                Vec::new()
            };
            let names: Vec<String> = kids
                .iter()
                .filter(|k| {
                    unsafe { k.CachedControlType() }.is_ok_and(|t| t == UIA_ListItemControlTypeId)
                })
                .map(|k| bstr(unsafe { k.CachedName() }))
                .filter(|n| !n.trim().is_empty())
                .collect();
            let Some((node, enters_web)) = node(&el, depth, web, &names) else {
                continue;
            };
            let keep = node.role != Role::Container || node.abilities.any();
            // A group with nothing of its own adds no level to what is shown.
            let next = if keep { depth + 1 } else { depth };
            let id = if keep { runtime_id(&el) } else { Vec::new() };
            nodes.push(Node {
                element: (keep && !id.is_empty()).then(|| {
                    std::sync::Arc::new(UiaElement { element: el, id })
                        as std::sync::Arc<dyn Element>
                }),
                ..node
            });
            if next >= MAX_DEPTH || walked + 1 >= MAX_WALK_DEPTH {
                complete = false;
                continue;
            }
            for kid in kids.into_iter().rev() {
                stack.push((kid, next, walked + 1, enters_web));
            }
        }
        Ok(Tree {
            nodes,
            complete,
            note: None,
        })
    }

    // ─── Acting (D2) ───────────────────────────────────────────────

    pub(super) fn uia_act(element: &dyn Element, action: &ControlAction) -> Result<()> {
        let el = &uia(element)?.element;
        let refused = |what: &str| -> anyhow::Error {
            NeedsScreen(format!(
                "this control offers no way to {what} without the screen"
            ))
            .into()
        };
        let result = match action {
            ControlAction::Press => {
                if let Ok(p) = unsafe {
                    el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                } {
                    unsafe { p.Invoke() }
                } else if let Ok(p) = unsafe {
                    el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
                } {
                    unsafe { p.Toggle() }
                } else if let Ok(p) = unsafe {
                    el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                        UIA_SelectionItemPatternId,
                    )
                } {
                    unsafe { p.Select() }
                } else if let Ok(p) = unsafe {
                    el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                        UIA_ExpandCollapsePatternId,
                    )
                } {
                    let collapsed = unsafe { p.CurrentExpandCollapseState() }
                        .is_ok_and(|s| s == ExpandCollapseState_Collapsed);
                    if collapsed {
                        unsafe { p.Expand() }
                    } else {
                        unsafe { p.Collapse() }
                    }
                } else {
                    return Err(refused("press it"));
                }
            }
            ControlAction::SetValue(text) => {
                if let Some(p) = unsafe {
                    el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
                }
                .ok()
                .filter(|p| !unsafe { p.CurrentIsReadOnly() }.is_ok_and(|b| b.as_bool()))
                {
                    unsafe { p.SetValue(&BSTR::from(text.as_str())) }
                } else if let Ok(p) = unsafe {
                    el.GetCurrentPatternAs::<IUIAutomationRangeValuePattern>(
                        UIA_RangeValuePatternId,
                    )
                } {
                    let n: f64 = text
                        .trim()
                        .parse()
                        .map_err(|_| anyhow!("this control takes a number, not \"{text}\""))?;
                    unsafe { p.SetValue(n) }
                } else {
                    return Err(refused("put text in it"));
                }
            }
            ControlAction::Choose(name) => return Self::uia_choose(el, name),
            ControlAction::Confirm => {
                match unsafe {
                    el.GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                } {
                    Ok(p) => unsafe { p.Invoke() },
                    Err(_) => return Err(refused("submit it")),
                }
            }
            ControlAction::ScrollIntoView => {
                match unsafe {
                    el.GetCurrentPatternAs::<IUIAutomationScrollItemPattern>(
                        UIA_ScrollItemPatternId,
                    )
                } {
                    Ok(p) => unsafe { p.ScrollIntoView() },
                    Err(_) => return Err(refused("scroll it into view")),
                }
            }
        };
        result.map_err(|e| {
            if e.code().0 == ELEMENT_GONE {
                anyhow!("the control is gone; `read` the window again")
            } else {
                anyhow!("the app did not do it ({e})")
            }
        })
    }

    /// Choose a list's option: an editable combo box takes it as its
    /// value; otherwise the list is opened, the item selected, and the
    /// list closed again.
    fn uia_choose(el: &IUIAutomationElement, name: &str) -> Result<()> {
        if let Some(p) =
            unsafe { el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
                .ok()
                .filter(|p| !unsafe { p.CurrentIsReadOnly() }.is_ok_and(|b| b.as_bool()))
        {
            return unsafe { p.SetValue(&BSTR::from(name)) }
                .map_err(|e| anyhow!("the list did not take it ({e})"));
        }
        let uia = automation()?;
        let walker = unsafe { uia.ControlViewWalker() }?;
        let cache = cache_request(uia)?;
        let expand = unsafe {
            el.GetCurrentPatternAs::<IUIAutomationExpandCollapsePattern>(
                UIA_ExpandCollapsePatternId,
            )
        }
        .ok();
        if let Some(e) = &expand {
            let _ = unsafe { e.Expand() };
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        // The items may sit under a list inside the combo box.
        let mut items = Vec::new();
        let mut queue = children(&walker, &cache, el);
        while let Some(item) = queue.pop() {
            let kind = unsafe { item.CachedControlType() };
            if kind.is_ok_and(|k| k == UIA_ListItemControlTypeId) {
                items.push((bstr(unsafe { item.CachedName() }), item));
            } else if items.len() + queue.len() < 500 {
                queue.extend(children(&walker, &cache, &item));
            }
        }
        let found = items.iter().find(|(n, _)| same_text(n, name));
        let result = match found {
            Some((_, item)) => match unsafe {
                item.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(
                    UIA_SelectionItemPatternId,
                )
            } {
                Ok(p) => {
                    unsafe { p.Select() }.map_err(|e| anyhow!("the list did not take it ({e})"))
                }
                Err(_) => Err(NeedsScreen(
                    "its options cannot be chosen without the screen".into(),
                )
                .into()),
            },
            None => {
                let names: Vec<&str> = items.iter().map(|(n, _)| n.as_str()).collect();
                Err(anyhow!(
                    "the list has no option \"{name}\"{}",
                    if names.is_empty() {
                        String::new()
                    } else {
                        format!("; its options are: {}", names.join(" | "))
                    }
                ))
            }
        };
        if let Some(e) = &expand {
            let _ = unsafe { e.Collapse() };
        }
        result
    }

    pub(super) fn uia_control_window(element: &dyn Element) -> Option<u64> {
        let uia_api = automation().ok()?;
        let walker = unsafe { uia_api.RawViewWalker() }.ok()?;
        let mut el = uia(element).ok()?.element.clone();
        for _ in 0..64 {
            let handle: HWND = unsafe { el.CurrentNativeWindowHandle() }.ok()?;
            if !handle.is_invalid() {
                let root = unsafe { GetAncestor(handle, GA_ROOT) };
                return (!root.is_invalid()).then(|| hwnd_id(root));
            }
            el = unsafe { walker.GetParentElement(&el) }.ok()?;
        }
        None
    }

    pub(super) fn uia_control_state(element: &dyn Element) -> Result<Option<ControlState>> {
        let el = &uia(element)?.element;
        let password = match unsafe { el.CurrentIsPassword() } {
            Ok(b) => b.as_bool(),
            Err(e) if e.code().0 == ELEMENT_GONE => return Ok(None),
            Err(e) => bail!("the app did not answer ({e})"),
        };
        let value = if password {
            None
        } else {
            unsafe { el.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) }
                .ok()
                .and_then(|p| unsafe { p.CurrentValue() }.ok())
                .map(|b| b.display().to_string())
        };
        let checked =
            unsafe { el.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId) }
                .ok()
                .and_then(|p| unsafe { p.CurrentToggleState() }.ok())
                .map(|s| s == ToggleState_On);
        let selected = unsafe {
            el.GetCurrentPatternAs::<IUIAutomationSelectionItemPattern>(UIA_SelectionItemPatternId)
        }
        .ok()
        .and_then(|p| unsafe { p.CurrentIsSelected() }.ok())
        .is_some_and(|b| b.as_bool());
        Ok(Some(ControlState {
            value,
            checked,
            selected,
        }))
    }
}
