//! Stable column order and weights are independent from stacking and expansion.
use serde::{Deserialize, Serialize};

#[derive(Debug, Default)]
pub struct Arrangement {
    columns: Vec<(u64, i32)>,
    pub maximized: Option<u64>,
    pub fullscreen: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
pub enum Change {
    Left,
    Right,
    Grow,
    Shrink,
    Equalize,
    Maximize,
    Unmaximize,
    Fullscreen,
    Unfullscreen,
    Restore,
}

impl Arrangement {
    pub fn insert(&mut self, id: u64) {
        self.columns.push((id, 10));
        self.clear();
    }

    pub fn remove(&mut self, id: u64) {
        self.columns.retain(|c| c.0 != id);
        if self.expanded() == Some(id) {
            self.clear();
        }
    }

    fn clear(&mut self) {
        self.maximized = None;
        self.fullscreen = None;
    }

    pub fn expanded(&self) -> Option<u64> {
        self.fullscreen.or(self.maximized)
    }

    pub fn index(&self, id: u64) -> usize {
        self.columns
            .iter()
            .position(|c| c.0 == id)
            .expect("registered column")
    }

    pub fn edges(&self, i: usize) -> (i32, i32, i32) {
        let left = self.columns[..i].iter().map(|c| c.1).sum::<i32>();
        (
            left,
            left + self.columns[i].1,
            self.columns.iter().map(|c| c.1).sum(),
        )
    }

    pub fn change(&mut self, id: u64, change: Change) -> Result<(), &'static str> {
        use Change::*;
        let i = self.index(id);
        let count = self.columns.len();
        match change {
            Fullscreen => {
                if self.maximized != Some(id) {
                    self.clear();
                }
                self.fullscreen = Some(id);
            }
            Unfullscreen if self.fullscreen == Some(id) => self.fullscreen = None,
            Maximize => {
                self.fullscreen = None;
                self.maximized = Some(id);
            }
            Unmaximize if self.maximized == Some(id) => self.maximized = None,
            Restore => self.clear(),
            Equalize => {
                self.clear();
                self.columns.iter_mut().for_each(|c| c.1 = 10);
            }
            Left | Right => {
                let j = if matches!(change, Left) {
                    i.checked_sub(1)
                } else {
                    Some(i + 1)
                };
                let j = j.filter(|j| *j < count).ok_or("Already at edge")?;
                self.clear();
                self.columns.swap(i, j);
            }
            Grow | Shrink => {
                if count < 2 {
                    return Err("Need a second column");
                }
                let j = if i + 1 < count { i + 1 } else { i - 1 };
                let (src, dst) = if matches!(change, Grow) {
                    (j, i)
                } else {
                    (i, j)
                };
                if self.columns[src].1 <= 4 {
                    return Err("Minimum width reached");
                }
                self.clear();
                self.columns[src].1 -= 2;
                self.columns[dst].1 += 2;
            }
            _ => return Err("Window is not in that mode"),
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fullscreen_preserves_maximized_mode_and_custom_columns() {
        let mut a = Arrangement::default();
        for id in 1..=3 {
            a.insert(id);
        }
        a.change(2, Change::Left).unwrap();
        a.change(2, Change::Grow).unwrap();
        assert_eq!(a.edges(0), (0, 12, 30));
        a.change(2, Change::Maximize).unwrap();
        a.change(2, Change::Fullscreen).unwrap();
        a.change(2, Change::Unfullscreen).unwrap();
        assert_eq!(a.expanded(), Some(2));
        a.change(2, Change::Restore).unwrap();
        assert_eq!(a.index(2), 0);
        assert_eq!(a.edges(0), (0, 12, 30));
        a.change(1, Change::Fullscreen).unwrap();
        a.remove(1);
        assert_eq!(a.expanded(), None);
        assert!(a.change(2, Change::Left).is_err());
    }
}
