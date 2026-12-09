/*
 * This file is part of espanso.
 *
 * Copyright (C) 2019-2021 Federico Terzi
 *
 * espanso is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version.
 *
 * espanso is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 * GNU General Public License for more details.
 *
 * You should have received a copy of the GNU General Public License
 * along with espanso.  If not, see <https://www.gnu.org/licenses/>.
 */

use super::super::Middleware;
use crate::event::Event;

pub trait ModifierStatusProvider {
    fn is_any_conflicting_modifier_pressed(&self) -> bool;
}

/// This middleware is used to delay the injection of text until
/// all modifiers have been released. This is needed as otherwise,
/// injections might misbehave as pressed modifiers might alter
/// the keys being injected.
#[allow(dead_code)]
pub struct DelayForModifierReleaseMiddleware<'a> {
    provider: &'a dyn ModifierStatusProvider,
}

impl<'a> DelayForModifierReleaseMiddleware<'a> {
    pub fn new(provider: &'a dyn ModifierStatusProvider) -> Self {
        Self { provider }
    }
}

impl Middleware for DelayForModifierReleaseMiddleware<'_> {
    fn name(&self) -> &'static str {
        "delay_modifiers"
    }

    fn next(&self, event: Event, _: &mut dyn FnMut(Event)) -> Event {
        event
    }
}
