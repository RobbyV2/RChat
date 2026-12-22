#![no_std]

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub calls: u32,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Meter {
    budget: Budget,
    calls: u32,
    bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exhausted {
    Calls,
    Bytes,
}

impl Meter {
    pub const fn new(budget: Budget) -> Self {
        Self {
            budget,
            calls: 0,
            bytes: 0,
        }
    }

    pub const fn budget(self) -> Budget {
        self.budget
    }

    pub const fn used(self) -> Budget {
        Budget {
            calls: self.calls,
            bytes: self.bytes,
        }
    }

    pub fn consume(&mut self, bytes: u64) -> Result<(), Exhausted> {
        let calls = self.calls.checked_add(1).ok_or(Exhausted::Calls)?;
        if calls > self.budget.calls {
            return Err(Exhausted::Calls);
        }
        let total = self.bytes.checked_add(bytes).ok_or(Exhausted::Bytes)?;
        if total > self.budget.bytes {
            return Err(Exhausted::Bytes);
        }
        self.calls = calls;
        self.bytes = total;
        Ok(())
    }

    pub fn reset(&mut self) {
        self.calls = 0;
        self.bytes = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enforces_call_and_byte_budgets_without_partial_charge() {
        let mut meter = Meter::new(Budget {
            calls: 2,
            bytes: 10,
        });
        assert_eq!(meter.consume(6), Ok(()));
        assert_eq!(meter.consume(5), Err(Exhausted::Bytes));
        assert_eq!(meter.used(), Budget { calls: 1, bytes: 6 });
        assert_eq!(meter.consume(4), Ok(()));
        assert_eq!(meter.consume(0), Err(Exhausted::Calls));
        meter.reset();
        assert_eq!(meter.used(), Budget { calls: 0, bytes: 0 });
    }
}
