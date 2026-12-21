use gpui::prelude::FluentBuilder;
use gpui::{
    Action, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent,
    MouseButton, ParentElement, Render, Styled, WeakEntity, Window, div, px, rgba,
};
use pinpaste_core::pin::{PinContent, PinGroupId, PinId, PinItem};

use crate::actions::{
    ClosePin, CopyPin, FlipPinHorizontal, FlipPinVertical, HidePin, OcrPin, ResetPinScale,
    RotatePinCcw, RotatePinCw, SavePin, SavePinAs, TogglePinAnnotate, TogglePinColorPicker,
    TogglePinThumbnail,
};
use crate::state::{AppServices, AppStore, PinManager};
use crate::theme::ThemePalette;

pub const PIN_MENU_WIDTH: f32 = 296.0;
pub const PIN_MENU_HEIGHT_IMAGE: f32 = 492.0;
pub const PIN_MENU_HEIGHT_NON_IMAGE: f32 = 240.0;

/// Unclipped floating context menu popup window anchored to the global right-click position.
/// Works identically even on tiny (e.g. 48x48 or 84x84 thumbnail) pin windows without clipping.
pub struct PinContextMenuView {
    pin_id: PinId,
    pin: Entity<PinItem>,
    manager: WeakEntity<PinManager>,
    focus_handle: FocusHandle,
    was_activated: bool,
    is_annotating: bool,
}

impl PinContextMenuView {
    pub fn new(
        pin_id: PinId,
        pin: Entity<PinItem>,
        manager: WeakEntity<PinManager>,
        is_annotating: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        window.focus(&focus_handle, cx);
        let cfg = cx.global::<AppStore>().config.clone();
        cx.observe(&cfg, |_, _, cx| cx.notify()).detach();
        cx.observe(&pin, |_, _, cx| cx.notify()).detach();
        cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active() {
                this.was_activated = true;
            } else if this.was_activated {
                this.close_self(cx);
            }
        })
        .detach();
        let handle = window.window_handle();
        let ext = std::sync::Arc::clone(&cx.global::<AppServices>().platform.window_ext);
        crate::gpui_compat::schedule_native_window_op(handle, cx, move |raw| {
            let _ = ext.set_ime_enabled(raw, false);
        });
        Self {
            pin_id,
            pin,
            manager,
            focus_handle,
            was_activated: window.is_window_active(),
            is_annotating,
        }
    }

    fn close_self(&self, cx: &mut Context<Self>) {
        if let Some(mgr) = self.manager.upgrade() {
            PinManager::close_context_menu(mgr, cx);
        }
    }

    fn run_pin_action(&self, action: Box<dyn Action>, cx: &mut Context<Self>) {
        if let Some(mgr) = self.manager.upgrade() {
            PinManager::close_context_menu(mgr.clone(), cx);
            PinManager::dispatch_action_to_pin(mgr, self.pin_id, action, cx);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key.as_str() == "escape" {
            self.close_self(cx);
        }
        if !event.keystroke.modifiers.platform && !event.keystroke.modifiers.control {
            cx.stop_propagation();
        }
    }
}

impl Focusable for PinContextMenuView {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PinContextMenuView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (pm, palette) = {
            let cfg_store = cx.global::<AppStore>().config.read(cx);
            (
                cfg_store.strings.pin_menu.clone(),
                ThemePalette::resolve(cfg_store.config.general.theme),
            )
        };
        let (is_image, opacity_pct, is_thumb, picker_on, current_group) = {
            let p = self.pin.read(cx);
            (
                matches!(
                    p.content,
                    PinContent::Image { .. } | PinContent::ImageFile { .. }
                ),
                (p.opacity * 100.0).round() as u32,
                p.thumbnail_mode,
                p.color_picker_active,
                p.group_id,
            )
        };

        let menu_item = |label: String, shortcut: String, active: bool| {
            div()
                .w_full()
                .h(px(26.0))
                .min_w_0()
                .px_2p5()
                .rounded_sm()
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .text_xs()
                .bg(if active {
                    palette.control_active
                } else {
                    rgba(0x00000000)
                })
                .text_color(if active {
                    palette.control_active_text
                } else {
                    palette.text_primary
                })
                .hover(|s| s.bg(palette.menu_hover).text_color(palette.text_primary))
                .child(div().min_w_0().whitespace_nowrap().child(label))
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(palette.text_muted)
                        .child(shortcut),
                )
        };

        #[cfg(target_os = "macos")]
        let (k_copy, k_save, k_save_as, k_picker) = ("⌘C", "⌘S", "⇧⌘S", "⌥C");
        #[cfg(not(target_os = "macos"))]
        let (k_copy, k_save, k_save_as, k_picker) = ("Ctrl+C", "Ctrl+S", "Ctrl+Shift+S", "Alt+C");

        let mut menu = div()
            .track_focus(&self.focus_handle)
            .size_full()
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(palette.menu_border)
            .bg(palette.menu_bg)
            .flex()
            .flex_col()
            .gap_0p5()
            .on_key_down(cx.listener(Self::on_key_down))
            .child(
                menu_item(pm.copy.clone(), k_copy.into(), false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.run_pin_action(Box::new(CopyPin), cx)),
                ),
            );

        if is_image {
            let annotate_label = if self.is_annotating {
                pm.annotate_done.clone()
            } else {
                pm.annotate.clone()
            };
            menu = menu
                .child(
                    menu_item(annotate_label, "Space".into(), self.is_annotating).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.run_pin_action(Box::new(TogglePinAnnotate), cx)
                        }),
                    ),
                )
                .child(
                    menu_item(pm.save.clone(), k_save.into(), false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.run_pin_action(Box::new(SavePin), cx)),
                    ),
                )
                .child(
                    menu_item(pm.save_as.clone(), k_save_as.into(), false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.run_pin_action(Box::new(SavePinAs), cx)),
                    ),
                )
                .when(cfg!(target_os = "macos"), |el| {
                    el.child(menu_item(pm.ocr.clone(), "O".into(), false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| this.run_pin_action(Box::new(OcrPin), cx)),
                    ))
                })
                .child(
                    menu_item(pm.rotate_cw.clone(), "R".into(), false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.run_pin_action(Box::new(RotatePinCw), cx)
                        }),
                    ),
                )
                .child(
                    menu_item(pm.rotate_ccw.clone(), "⇧R".into(), false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.run_pin_action(Box::new(RotatePinCcw), cx)
                        }),
                    ),
                )
                .child(
                    menu_item(pm.flip_h.clone(), "1".into(), false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.run_pin_action(Box::new(FlipPinHorizontal), cx)
                        }),
                    ),
                )
                .child(
                    menu_item(pm.flip_v.clone(), "2".into(), false).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.run_pin_action(Box::new(FlipPinVertical), cx)
                        }),
                    ),
                )
                .child(
                    menu_item(pm.color_picker.clone(), k_picker.into(), picker_on).on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            this.run_pin_action(Box::new(TogglePinColorPicker), cx)
                        }),
                    ),
                );
        }

        let pin_id = self.pin_id;
        let thumb_label = if is_thumb {
            pm.restore_size.clone()
        } else {
            pm.thumbnail.clone()
        };

        let group_chips = [
            (PinGroupId(0), pm.group_default.clone()),
            (PinGroupId(1), pm.group_work.clone()),
            (PinGroupId(2), pm.group_ref.clone()),
        ];
        let mut group_row = div().flex().gap_1();
        for (gid, gname) in group_chips {
            let active = current_group == gid;
            group_row = group_row.child(
                div()
                    .px_1p5()
                    .py_0p5()
                    .rounded_sm()
                    .border_1()
                    .border_color(if active {
                        palette.control_active_border
                    } else {
                        rgba(0x00000000)
                    })
                    .text_size(px(10.0))
                    .cursor_pointer()
                    .bg(if active {
                        palette.control_active
                    } else {
                        palette.surface
                    })
                    .text_color(if active {
                        palette.control_active_text
                    } else {
                        palette.text_secondary
                    })
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            if let Some(mgr) = this.manager.upgrade() {
                                PinManager::close_context_menu(mgr.clone(), cx);
                                PinManager::set_pin_group(mgr, pin_id, gid, cx);
                            }
                        }),
                    )
                    .child(gname),
            );
        }

        menu = menu
            .child(menu_item(thumb_label, "T".into(), is_thumb).on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.run_pin_action(Box::new(TogglePinThumbnail), cx)),
            ))
            .child(
                menu_item(pm.reset_scale.clone(), "0".into(), false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.run_pin_action(Box::new(ResetPinScale), cx)),
                ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(26.0))
                    .px_2p5()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(palette.text_secondary)
                    .child(format!("{} {opacity_pct}%", pm.opacity))
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(
                                div()
                                    .px_1p5()
                                    .rounded_sm()
                                    .bg(palette.surface)
                                    .text_color(palette.text_primary)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(palette.surface_hover))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            if let Some(mgr) = this.manager.upgrade() {
                                                PinManager::adjust_pin_opacity(
                                                    mgr, pin_id, -0.1, cx,
                                                );
                                            }
                                        }),
                                    )
                                    .child("-"),
                            )
                            .child(
                                div()
                                    .px_1p5()
                                    .rounded_sm()
                                    .bg(palette.surface)
                                    .text_color(palette.text_primary)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(palette.surface_hover))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, _, cx| {
                                            if let Some(mgr) = this.manager.upgrade() {
                                                PinManager::adjust_pin_opacity(
                                                    mgr, pin_id, 0.1, cx,
                                                );
                                            }
                                        }),
                                    )
                                    .child("+"),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(26.0))
                    .px_2p5()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_xs()
                    .text_color(palette.text_secondary)
                    .child(pm.group_label.clone())
                    .child(group_row),
            )
            .child(
                menu_item(
                    pm.click_through.clone(),
                    pm.click_through_hint.clone(),
                    false,
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        if let Some(mgr) = this.manager.upgrade() {
                            PinManager::close_context_menu(mgr.clone(), cx);
                            PinManager::set_pin_click_through(mgr, pin_id, true, cx);
                        }
                    }),
                ),
            )
            .child(div().h(px(1.0)).my_0p5().bg(palette.divider))
            .child(
                menu_item(pm.hide.clone(), "Esc".into(), false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.run_pin_action(Box::new(HidePin), cx)),
                ),
            )
            .child(
                menu_item(pm.destroy.clone(), "Del".into(), false).on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| this.run_pin_action(Box::new(ClosePin), cx)),
                ),
            );

        menu
    }
}
