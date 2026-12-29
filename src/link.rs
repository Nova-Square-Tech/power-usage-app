//! The few bytes of shared memory through which the sensor service hands its readings to Rigjoule.
use std::sync::atomic::{fence, AtomicU64, Ordering::*};

pub const NAME: &str = "Global\\Rigjoule.Sensor";
const MAGIC: u64 = u64::from_le_bytes(*b"Rigjoul1");

/// Written by the service only. `turn` is odd while a write is under way.
#[repr(C)]
#[derive(Default)]
pub struct Block { magic: AtomicU64, turn: AtomicU64, time: AtomicU64, cpu: AtomicU64, igpu: AtomicU64 }

pub type Temps = (Option<f64>, Option<f64>);

impl Block {
    pub fn write(&self, now: f64, (cpu, igpu): Temps) {
        let turn = self.turn.load(Relaxed) | 1;
        self.turn.store(turn, Relaxed);
        fence(Release);
        self.time.store(now.to_bits(), Relaxed);
        self.cpu.store(cpu.unwrap_or(f64::NAN).to_bits(), Relaxed);
        self.igpu.store(igpu.unwrap_or(f64::NAN).to_bits(), Relaxed);
        self.magic.store(MAGIC, Relaxed);
        self.turn.store(turn + 1, Release);
    }

    /// Nothing when the service has stopped updating.
    pub fn read(&self, now: f64) -> Temps {
        for _ in 0..100 {
            let turn = self.turn.load(Acquire);
            let [magic, time, cpu, igpu] = [&self.magic, &self.time, &self.cpu, &self.igpu].map(|v| v.load(Relaxed));
            fence(Acquire);
            if turn & 1 == 1 || self.turn.load(Relaxed) != turn { std::hint::spin_loop(); continue; }
            if magic != MAGIC || (now - f64::from_bits(time)).abs() > 10.0 { break; }
            let ok = |v: u64| Some(f64::from_bits(v)).filter(|t| (1.0..150.0).contains(t));
            return (ok(cpu), ok(igpu));
        }
        (None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn readings_cross_over() {
        let b = Block::default();
        assert_eq!(b.read(0.0), (None, None), "never written");
        b.write(1000.0, (Some(52.0), None));
        assert_eq!(b.read(1003.0), (Some(52.0), None));
        assert_eq!(b.read(1060.0), (None, None), "service stopped");
        b.write(1060.0, (Some(53.0), Some(47.0)));
        assert_eq!(b.read(1060.0), (Some(53.0), Some(47.0)));
        b.turn.fetch_add(1, SeqCst);
        assert_eq!(b.read(1060.0), (None, None), "write under way");
    }
}
