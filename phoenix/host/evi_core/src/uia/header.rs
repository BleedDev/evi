//! The channel toolbar is stationary. Read just its immediate children after
//! locating Pins; the chat list and its scrolling rows aren't part of this read.
use super::*;
use crate::plugins::services::HeaderIcon;
use std::sync::Arc;

#[derive(PartialEq)]
pub(crate) struct Header {
    pub hwnd: isize,
    pub gap: RECT,
    pub icons: Vec<HeaderIcon>,
}
static HEADER: Mutex<Option<Arc<Header>>> = Mutex::new(None);
pub(crate) fn current() -> Option<Arc<Header>> {
    HEADER.lock().unwrap().clone()
}
fn publish(next: Option<Header>) {
    let mut last = HEADER.lock().unwrap();
    if last.as_deref() != next.as_ref() {
        *last = next.map(Arc::new);
        drop(last);
        crate::render::wake();
    }
}

fn space(bounds: RECT, pins: RECT, items: &[(RECT, bool)]) -> Option<RECT> {
    let side = pins.bottom - pins.top;
    let center = pins.top + side / 2;
    if side < 16
        || pins.left < bounds.left
        || pins.right > bounds.right
        || pins.top < bounds.top
        || pins.bottom > bounds.bottom
    {
        return None;
    }
    let pad = side / 4;
    let mut right = pins.left;
    let mut left = bounds.left + pad;
    for &(r, button) in items
        .iter()
        .filter(|(r, _)| r.left < pins.left && r.top <= center && r.bottom > center)
    {
        if button && r.right - r.left <= side + 2 && (r.top - pins.top).abs() <= 2 {
            right = right.min(r.left);
        } else {
            left = left.max(r.right + pad);
        }
    }
    right -= pad;
    (right - left >= side).then_some(RECT {
        left,
        right,
        ..pins
    })
}

// A long topic can occupy every pixel up to Threads. Use the empty space
// beside Inbox instead of covering the topic or stealing clicks from it.
fn title_space(bounds: RECT, items: &[(RECT, bool)]) -> Option<RECT> {
    let middle = bounds.left + (bounds.right - bounds.left) / 2;
    let inbox = items
        .iter()
        .filter(|(r, button)| {
            let side = r.bottom - r.top;
            *button
                && r.left > middle
                && side >= 16
                && (r.right - r.left - side).abs() <= 2
                && r.top >= bounds.top
                && r.top - bounds.top < side / 2
        })
        .map(|(r, _)| *r)
        .min_by_key(|r| r.left)?;
    let side = inbox.bottom - inbox.top;
    let mut left = middle;
    for (r, _) in items {
        if r.left < inbox.left && r.bottom > inbox.top && r.top < inbox.bottom {
            left = left.max(r.right + side / 2);
        }
    }
    let right = inbox.left - side / 2;
    (right - left >= side).then_some(RECT {
        left,
        right,
        ..inbox
    })
}

#[derive(Default)]
pub(super) struct Tracker {
    toolbar: Option<IUIAutomationElement>,
    checked: Option<Instant>,
}
impl Tracker {
    pub(super) unsafe fn update(&mut self, uia: &Uia, window: Option<HWND>) {
        let Some(hwnd) = window else {
            self.toolbar = None;
            self.checked = None;
            publish(None);
            return;
        };
        let interval = if self.toolbar.is_some() { 150 } else { 500 };
        if self
            .checked
            .is_some_and(|t| t.elapsed() < Duration::from_millis(interval))
        {
            return;
        }
        self.checked = Some(Instant::now());
        let Some(icons) = crate::plugins::services::header_icons() else {
            return;
        };
        if icons.is_empty() {
            self.toolbar = None;
            publish(None);
            return;
        }
        let gap = self
            .read(uia, hwnd)
            .ok()
            .flatten()
            .or_else(|| {
                if self.toolbar.is_none() && here().is_none() {
                    return None;
                }
                let pane = if let Some(toolbar) = self.toolbar.as_ref() {
                    uia.walker.GetParentElement(toolbar).ok()?
                } else {
                    let root = uia.a.ElementFromHandle(hwnd).ok()?;
                    uia.walker.GetFirstChildElement(&root).ok()?
                };
                let (bounds, _, items) = children(uia, &pane).ok()?;
                title_space(bounds, &items)
            })
            .map(|r| to_client(hwnd, r));
        if gap.is_none() {
            self.toolbar = None;
        }
        publish(gap.map(|gap| Header {
            hwnd: hwnd.0 as isize,
            gap,
            icons,
        }));
    }
    unsafe fn read(&mut self, uia: &Uia, hwnd: HWND) -> windows::core::Result<Option<RECT>> {
        if self.toolbar.is_none() {
            let pins = uia.a.CreatePropertyCondition(
                UIA_AutomationIdPropertyId,
                &VARIANT::from(BSTR::from("tb-pins")),
            )?;
            let root = uia.a.ElementFromHandle(hwnd)?;
            let anchor = root.FindFirst(TreeScope_Descendants, &pins)?;
            self.toolbar = Some(uia.walker.GetParentElement(&anchor)?);
        }
        let (bounds, pins, items) = children(uia, self.toolbar.as_ref().unwrap())?;
        if pins.is_none() {
            self.toolbar = None;
        }
        Ok(pins.and_then(|p| space(bounds, p, &items)))
    }
}

unsafe fn children(
    uia: &Uia,
    bar: &IUIAutomationElement,
) -> windows::core::Result<(RECT, Option<RECT>, Vec<(RECT, bool)>)> {
    let req = uia.a.CreateCacheRequest()?;
    req.AddProperty(UIA_AutomationIdPropertyId)?;
    req.AddProperty(UIA_BoundingRectanglePropertyId)?;
    req.AddProperty(UIA_ControlTypePropertyId)?;
    req.SetTreeScope(TreeScope(TreeScope_Element.0 | TreeScope_Children.0))?;
    let bar = bar.BuildUpdatedCache(&req)?;
    let bounds = bar.CachedBoundingRectangle()?;
    let children = bar.GetCachedChildren()?;
    let mut items = Vec::new();
    let mut pins = None;
    for i in 0..children.Length()? {
        let item = children.GetElement(i)?;
        let r = item.CachedBoundingRectangle()?;
        if item.CachedAutomationId()?.to_string() == "tb-pins" {
            pins = Some(r);
        }
        items.push((r, item.CachedControlType()? == UIA_ButtonControlTypeId));
    }
    Ok((bounds, pins, items))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn crowded_channels_can_use_the_title_bar_gap() {
        let bounds = RECT {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1020,
        };
        let inbox = RECT {
            left: -236,
            top: 5,
            right: -206,
            bottom: 35,
        };
        let back = RECT {
            left: -1910,
            right: -1880,
            ..inbox
        };
        let title = RECT {
            left: -981,
            right: -870,
            ..inbox
        };
        let gap = title_space(bounds, &[(inbox, true), (back, true), (title, false)]).unwrap();
        assert_eq!((gap.left, gap.right), (-855, -251));
        assert!(title_space(
            bounds,
            &[
                (inbox, true),
                (
                    RECT {
                        right: -250,
                        ..title
                    },
                    false
                )
            ]
        )
        .is_none());
    }
    #[test]
    fn leaves_native_buttons_and_long_channel_titles_alone() {
        let bar = RECT {
            left: 469,
            top: 41,
            right: 1920,
            bottom: 102,
        };
        let pins = RECT {
            left: 1500,
            top: 51,
            right: 1540,
            bottom: 91,
        };
        let threads = RECT {
            left: 1400,
            right: 1440,
            ..pins
        };
        let title = RECT {
            left: 524,
            right: 656,
            ..pins
        };
        let gap = space(bar, pins, &[(threads, true), (title, false)]).unwrap();
        assert_eq!((gap.left, gap.right), (666, 1390));
        assert!(space(
            bar,
            pins,
            &[
                (threads, true),
                (
                    RECT {
                        right: 1360,
                        ..title
                    },
                    false
                )
            ]
        )
        .is_none());
        assert!(space(bar, RECT::default(), &[]).is_none());
    }
}
