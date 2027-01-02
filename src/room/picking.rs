//! Pointer silhouettes are shared by artwork, independent of the rigid body's
//! convex collision geometry. The exporter centers the artwork on Position.
use super::*;

impl Object {
    pub(crate) fn mirrored_prop(&self) -> bool {
        self.kind == Kind::Training && self.actor.as_ref().is_some_and(|a| a.facing < 0)
    }

    pub(crate) fn prop_frame<'a, T: ?Sized>(
        &self,
        closed: &'a T,
        open: Option<&'a T>,
        active: Option<&'a T>,
        broken: Option<&'a T>,
    ) -> &'a T {
        // Mines use a strip, and moving platforms store their endpoint in opened.
        if self.broken
            && let Some(broken) = broken
        {
            broken
        } else if matches!(self.kind, Kind::Mine | Kind::Platform) {
            closed
        } else if self.opened {
            open.unwrap_or(closed)
        } else if self.alarm_panel() && !self.interactive
            || self.all_action == "robocell" && self.triggered
        {
            active.unwrap_or(closed)
        } else {
            closed
        }
    }
}

pub type Silhouettes = crate::content::Table<PickingTable>;

#[derive(Default, Serialize, Deserialize)]
pub struct PickingTable {
    pub props: BTreeMap<String, PropMasks>,
    pub loot: BTreeMap<String, Mask>,
}

#[derive(Serialize, Deserialize)]
pub struct PropMasks {
    pub closed: Mask,
    pub open: Option<Mask>,
    pub active: Option<Mask>,
}

#[derive(Serialize, Deserialize)]
pub struct Mask {
    size: [u32; 2],
    pixels: Vec<u8>,
}

impl Mask {
    pub const SCALE: f32 = 2. * TILE;

    pub fn from_alpha(size: [u32; 2], alpha: &[u8]) -> Self {
        assert_eq!(alpha.len(), (size[0] * size[1]) as usize);
        // Some sprites are translucent even at the center.
        let threshold = alpha.iter().copied().max().unwrap_or(0).div_ceil(2).max(1);
        let mut pixels = vec![0; alpha.len().div_ceil(8)];
        for (i, &a) in alpha.iter().enumerate() {
            if a >= threshold {
                pixels[i / 8] |= 1 << (i % 8);
            }
        }
        Self { size, pixels }
    }

    pub fn contains(&self, local: Vec2) -> bool {
        let size = UVec2::from(self.size).as_vec2();
        let p = local * vec2(Self::SCALE, -Self::SCALE) + size * 0.5;
        if !p.cmpge(Vec2::ZERO).all() || !p.cmplt(size).all() {
            return false;
        }
        let i = p.y as usize * self.size[0] as usize + p.x as usize;
        self.pixels[i / 8] & (1 << (i % 8)) != 0
    }
}

impl Silhouettes {
    pub(crate) fn prop(&self, obj: &Object) -> Option<&Mask> {
        let frames = self.props.get(&obj.id)?;
        Some(obj.prop_frame(
            &frames.closed,
            frames.open.as_ref(),
            frames.active.as_ref(),
            None,
        ))
    }
}
