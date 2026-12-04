use anyhow::{Result, ensure};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Horizontal,
    Vertical,
}
#[derive(Clone, Debug)]
pub enum Node {
    Leaf(u64),
    Split {
        axis: Axis,
        first: Box<Node>,
        second: Box<Node>,
        ratio: f64,
    },
}
impl Node {
    pub fn keys(&self) -> Vec<u64> {
        match self {
            Self::Leaf(k) => vec![*k],
            Self::Split { first, second, .. } => [first.keys(), second.keys()].concat(),
        }
    }
    fn insert(&mut self, active: u64, new: u64, axis: Axis) {
        match self {
            Self::Leaf(k) if *k == active => {
                *self = Self::Split {
                    axis,
                    first: Box::new(Self::Leaf(*k)),
                    second: Box::new(Self::Leaf(new)),
                    ratio: 0.5,
                }
            }
            Self::Split { first, second, .. } => {
                first.insert(active, new, axis);
                second.insert(active, new, axis);
            }
            _ => (),
        }
    }
    fn discard(self, key: u64) -> Option<Self> {
        match self {
            Self::Leaf(k) => (k != key).then_some(Self::Leaf(k)),
            Self::Split {
                axis,
                first,
                second,
                ratio,
            } => match (first.discard(key), second.discard(key)) {
                (Some(a), Some(b)) => Some(Self::Split {
                    axis,
                    first: Box::new(a),
                    second: Box::new(b),
                    ratio,
                }),
                (a, b) => a.or(b),
            },
        }
    }
    pub fn set_ratio(&mut self, path: &[bool], value: f64) {
        if let Self::Split {
            first,
            second,
            ratio,
            ..
        } = self
        {
            if let Some((right, rest)) = path.split_first() {
                if *right { second } else { first }.set_ratio(rest, value);
            } else if value.is_finite() {
                *ratio = value.clamp(0.05, 0.95);
            }
        }
    }
}
#[derive(Clone, Debug)]
pub struct Layout {
    pub root: Node,
    pub active: u64,
    pub zoomed: bool,
}
impl Layout {
    pub fn new(initial: u64) -> Self {
        Self {
            root: Node::Leaf(initial),
            active: initial,
            zoomed: false,
        }
    }
    pub fn focus(&mut self, key: u64) -> Result<()> {
        ensure!(self.root.keys().contains(&key), "Unknown pane");
        self.active = key;
        Ok(())
    }
    pub fn split(&mut self, new: u64, axis: Axis) -> Result<()> {
        ensure!(!self.root.keys().contains(&new), "Pane already exists");
        self.root.insert(self.active, new, axis);
        self.active = new;
        self.zoomed = false;
        Ok(())
    }
    pub fn close(&mut self, key: u64) -> Result<()> {
        let keys = self.root.keys();
        let pos = keys
            .iter()
            .position(|k| *k == key)
            .ok_or_else(|| anyhow::anyhow!("Unknown pane"))?;
        ensure!(
            keys.len() > 1,
            "Close the workspace to remove its last pane"
        );
        self.root = self.root.clone().discard(key).expect("More than one pane");
        if self.active == key {
            let keys = self.root.keys();
            self.active = keys[pos.min(keys.len() - 1)];
            self.zoomed = false;
        }
        Ok(())
    }
    pub fn cycle(&mut self, step: i32) {
        let keys = self.root.keys();
        let pos = keys.iter().position(|k| *k == self.active).unwrap_or(0) as i32;
        self.active = keys[(pos + step).rem_euclid(keys.len() as i32) as usize];
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_split_close_zoom_preserves_identity() -> Result<()> {
        let mut l = Layout::new(1);
        l.split(2, Axis::Horizontal)?;
        l.split(3, Axis::Vertical)?;
        l.focus(1)?;
        l.split(4, Axis::Vertical)?;
        assert_eq!(l.root.keys(), [1, 4, 2, 3]);
        l.zoomed = true;
        l.close(4)?;
        assert_eq!(l.active, 2);
        assert!(!l.zoomed);
        assert_eq!(l.root.keys(), [1, 2, 3]);
        l.cycle(-1);
        assert_eq!(l.active, 1);
        l.close(1)?;
        l.close(2)?;
        assert!(l.close(3).is_err());
        Ok(())
    }
    #[test]
    fn duplicate_split_is_atomic() {
        let mut l = Layout::new(1);
        assert!(l.split(1, Axis::Vertical).is_err());
        assert_eq!(l.root.keys(), [1]);
    }
}
