//! What a plugin reads of an `event` it's lent: what the user did to a widget.

use gw_plugin_api::gw_core::SelectionMode;
use gw_plugin_api::modifier_mode;

use super::{LentEvent, Place, Rgb, Value};
use crate::bindings::gausswerk::plugin::types::SelectionMode as WitMode;
use crate::bindings::gausswerk::plugin::widgets::{DropPlace, HostEvent};
use crate::engine::{self, Resource};
use crate::host::State;

impl HostEvent for State {
    fn id(&mut self, _: Resource<LentEvent>) -> engine::Result<String> {
        Ok(self.ui.lent_event()?.id.clone())
    }

    fn done(&mut self, _: Resource<LentEvent>) -> engine::Result<bool> {
        Ok(self.ui.lent_event()?.done)
    }

    fn clicked(&mut self, _: Resource<LentEvent>) -> engine::Result<bool> {
        Ok(match self.ui.lent_event()?.value {
            Value::Clicked | Value::DoubleClicked => true,
            Value::Pointed(pointed) => pointed.clicks > 0,
            _ => false,
        })
    }

    fn double_clicked(&mut self, _: Resource<LentEvent>) -> engine::Result<bool> {
        Ok(match self.ui.lent_event()?.value {
            Value::DoubleClicked => true,
            Value::Pointed(pointed) => pointed.clicks == 2,
            _ => false,
        })
    }

    fn dropped(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<(String, DropPlace)>> {
        let Value::Dropped(dropped) = &self.ui.lent_event()?.value else {
            return Ok(None);
        };
        let place = match dropped.place {
            Place::Above => DropPlace::Above,
            Place::Onto => DropPlace::Onto,
            Place::Below => DropPlace::Below,
        };
        Ok(Some((dropped.target.clone(), place)))
    }

    fn at(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<(f64, f64)>> {
        Ok(match self.ui.lent_event()?.value {
            Value::Pointed(pointed) => Some(pointed.at),
            _ => None,
        })
    }

    fn pressed_at(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<(f64, f64)>> {
        Ok(match self.ui.lent_event()?.value {
            Value::Pointed(pointed) => Some(pointed.pressed_at),
            _ => None,
        })
    }

    fn reset(&mut self, _: Resource<LentEvent>) -> engine::Result<bool> {
        Ok(self.ui.lent_event()?.value == Value::Reset)
    }

    fn on(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<bool>> {
        Ok(match self.ui.lent_event()?.value {
            Value::Toggled(on) => Some(on),
            _ => None,
        })
    }

    fn number(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<f64>> {
        Ok(match self.ui.lent_event()?.value {
            Value::Number(v) => Some(v),
            _ => None,
        })
    }

    fn xyz(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<(f32, f32, f32)>> {
        Ok(match self.ui.lent_event()?.value {
            Value::Xyz(xyz) => Some(xyz.into()),
            _ => None,
        })
    }

    fn text(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<String>> {
        Ok(match &self.ui.lent_event()?.value {
            Value::Text(text) | Value::Cancelled(text) => Some(text.clone()),
            _ => None,
        })
    }

    fn cancelled(&mut self, _: Resource<LentEvent>) -> engine::Result<bool> {
        Ok(matches!(self.ui.lent_event()?.value, Value::Cancelled(_)))
    }

    fn picked(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<u32>> {
        Ok(match self.ui.lent_event()?.value {
            Value::Picked(i) => Some(i),
            _ => None,
        })
    }

    fn color(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<Rgb>> {
        Ok(match self.ui.lent_event()?.value {
            Value::Color(c) => Some(c),
            _ => None,
        })
    }

    fn range(&mut self, _: Resource<LentEvent>) -> engine::Result<Option<(f32, f32)>> {
        Ok(match self.ui.lent_event()?.value {
            Value::Range([start, end]) => Some((start, end)),
            _ => None,
        })
    }

    fn shift(&mut self, _: Resource<LentEvent>) -> engine::Result<bool> {
        Ok(self.ui.lent_event()?.held.shift)
    }

    fn alt(&mut self, _: Resource<LentEvent>) -> engine::Result<bool> {
        Ok(self.ui.lent_event()?.held.alt)
    }

    fn ctrl(&mut self, _: Resource<LentEvent>) -> engine::Result<bool> {
        Ok(self.ui.lent_event()?.held.ctrl)
    }

    fn command(&mut self, _: Resource<LentEvent>) -> engine::Result<bool> {
        Ok(self.ui.lent_event()?.held.command)
    }

    fn mode(&mut self, _: Resource<LentEvent>) -> engine::Result<WitMode> {
        let held = self.ui.lent_event()?.held;
        Ok(modifier_mode(held).unwrap_or(SelectionMode::Set).into())
    }

    fn drop(&mut self, _: Resource<LentEvent>) -> engine::Result<()> {
        Ok(())
    }
}
