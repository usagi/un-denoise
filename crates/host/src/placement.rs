//! Optional two-domain policy. CPU numbers are supplied by the operator,
//! never inferred from enumeration order. All calls stay on the audio thread.
use std::{marker::PhantomData, rc::Rc};
use windows::Win32::System::{
    SystemInformation::GROUP_AFFINITY,
    Threading::{
        GetActiveProcessorGroupCount, GetCurrentThread, GetThreadGroupAffinity,
        SetThreadAffinityMask,
    },
    WindowsProgramming::QueryThreadCycleTime,
};

#[derive(Default)]
struct Policy {
    avg: [f64; 2],
    low: [f64; 2],
    pressure: u8,
    age: u16,
    side: usize,
    probe: bool,
}
impl Policy {
    fn observe(&mut self, cost: u64) -> usize {
        let side = self.side;
        self.age = self.age.saturating_add(1);
        let avg = &mut self.avg[side];
        if *avg == 0. {
            *avg = cost as f64;
        } else {
            *avg += 0.05 * (cost as f64 - *avg);
        }
        let low = &mut self.low[side];
        if *low == 0. {
            *low = *avg;
        }
        *low = low.min(*avg).max([2600000., 3000000.][side]);
        let limit = (*low * 1.35).max([3900000., 4200000.][side]);
        self.pressure = if cost as f64 > limit {
            (self.pressure + 1).min(20)
        } else {
            self.pressure.saturating_sub(2)
        };
        if self.probe && self.age >= 18 {
            if self.avg[side] > self.avg[1 - side] * 0.94 {
                self.side = 1 - side;
            }
            self.probe = false;
            self.age = 0;
            self.pressure = 0;
        } else if !self.probe
            && self.age >= 48
            && (self.pressure >= 8 || (side == 1 && self.age >= 320))
        {
            self.side = 1 - side;
            self.probe = true;
            self.avg[self.side] = 0.;
            self.pressure = 0;
            self.age = 0;
        }
        self.side
    }
}
fn pair(s: &str) -> Option<[usize; 2]> {
    let (a, b) = s.split_once(',')?;
    let m = [
        1usize.checked_shl(a.parse().ok()?)?,
        1usize.checked_shl(b.parse().ok()?)?,
    ];
    (m[0] != m[1]).then_some(m)
}
pub(super) struct Placement {
    masks: [usize; 2],
    saved: usize,
    policy: Policy,
    thread_only: PhantomData<Rc<()>>,
}
impl Placement {
    pub(super) fn configured() -> Option<Self> {
        let masks = pair(&std::env::var("UNDENOISE_CCD_CPUS").ok()?)?;
        Self::bind(masks)
    }
    fn bind(masks: [usize; 2]) -> Option<Self> {
        // SAFETY: pseudo handles are for this process and the calling thread only.
        unsafe {
            let mut group = GROUP_AFFINITY::default();
            if GetActiveProcessorGroupCount() != 1 {
                return None;
            }
            GetThreadGroupAffinity(GetCurrentThread(), &mut group)
                .ok()
                .ok()?;
            let both = masks[0] | masks[1];
            if group.Mask & both != both {
                return None;
            }
            let saved = SetThreadAffinityMask(GetCurrentThread(), masks[0]);
            if saved == 0 {
                return None;
            }
            let guard = Self {
                masks,
                saved,
                policy: Policy::default(),
                thread_only: PhantomData,
            };
            (saved & both == both).then_some(guard)
        }
    }
    pub(super) fn cycles(&self) -> Option<u64> {
        let mut v = 0;
        // SAFETY: the output points to a live u64.
        unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut v) }.ok()?;
        Some(v)
    }
    pub(super) fn finish(&mut self, start: Option<u64>) -> bool {
        let Some(cost) = self.cycles().zip(start).and_then(|(a, b)| a.checked_sub(b)) else {
            return false;
        };
        let old = self.policy.side;
        let next = self.policy.observe(cost);
        // SAFETY: both masks were validated in configured.
        old == next || unsafe { SetThreadAffinityMask(GetCurrentThread(), self.masks[next]) } != 0
    }
}
impl Drop for Placement {
    fn drop(&mut self) {
        // SAFETY: !Send guard restores this thread's original nonzero mask.
        unsafe {
            SetThreadAffinityMask(GetCurrentThread(), self.saved);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn masks() {
        assert_eq!(pair("2,18"), Some([4, 262144]));
        for bad in ["", "2,2", "64,1", "3,4,5", "-1,5"] {
            assert_eq!(pair(bad), None);
        }
    }
    #[test]
    fn binding_is_scoped_to_the_current_thread() {
        fn mask() -> usize {
            let mut g = GROUP_AFFINITY::default();
            unsafe {
                GetThreadGroupAffinity(GetCurrentThread(), &mut g)
                    .ok()
                    .unwrap();
            }
            g.Mask
        }
        let original = mask();
        if original.count_ones() < 2 || unsafe { GetActiveProcessorGroupCount() } != 1 {
            return;
        }
        let first = 1usize << original.trailing_zeros();
        let second = 1usize << (original ^ first).trailing_zeros();
        {
            let mut guard = Placement::bind([first, second]).unwrap();
            assert_eq!(mask(), first);
            let start = guard.cycles();
            assert!(guard.finish(start));
            assert!(Placement::bind([first, second]).is_none());
        }
        assert_eq!(mask(), original);
    }
    #[test]
    fn pressure_and_return() {
        let mut p = Policy::default();
        for _ in 0..60 {
            assert_eq!(p.observe(2700000), 0);
        }
        for _ in 0..7 {
            assert_eq!(p.observe(6000000), 0);
        }
        assert_eq!(p.observe(6000000), 1);
        for _ in 0..18 {
            p.observe(6500000);
        }
        assert_eq!(p.side, 0);
        for _ in 0..55 {
            p.observe(6000000);
        }
        for _ in 0..18 {
            p.observe(3000000);
        }
        assert_eq!(p.side, 1);
    }
}
