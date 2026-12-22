//! Bounded, case-insensitive search over names in a description.

use crate::{Description, DmaRequest, Error, Field, InterruptRoute, Peripheral, Pin, Register};

/// Rows in one page of search results.
pub const PAGE: usize = 64;

/// One named thing whose path contains the query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hit {
    /// `USART1`
    Peripheral { instance: String, address: u64 },
    /// `USART1.TX PA9`: matches the signal path or the pin.
    Pin { instance: String, pin: Pin },
    /// `USART1.RX`
    Dma {
        instance: String,
        request: DmaRequest,
    },
    /// `USART1.GLOBAL USART1`: matches the signal path or the interrupt.
    Interrupt {
        instance: String,
        route: InterruptRoute,
        number: Option<u32>,
    },
    /// `USART1.ISR`
    Register {
        instance: String,
        address: u64,
        register: Register,
    },
    /// `USART1.ISR.RXNE`
    Field {
        instance: String,
        register: String,
        field: Field,
    },
}

/// One page of hits in description order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// All matches, including those outside this page.
    pub total: usize,
    pub offset: usize,
    pub hits: Vec<Hit>,
    /// Where the next page starts, while more remain.
    pub next_offset: Option<usize>,
}

struct Collector<'a> {
    query: &'a str,
    window: std::ops::Range<usize>,
    total: usize,
    hits: Vec<Hit>,
}

impl Collector<'_> {
    /// Count a match and build its row only inside the requested page.
    fn offer(&mut self, text: &str, hit: impl FnOnce() -> Hit) {
        if text.to_lowercase().contains(self.query) {
            if self.window.contains(&self.total) {
                self.hits.push(hit());
            }
            self.total += 1;
        }
    }
}

impl Description {
    /// Find instances, pins, DMA requests, interrupts, registers and fields
    /// whose name contains `query`, ignoring case. Descriptions are not
    /// searched. Pass an instance to stay within it.
    ///
    /// Returns up to [`PAGE`] hits from `offset`. An empty query matches
    /// nothing.
    ///
    /// # Errors
    /// Returns `invalid_description` for a malformed layout.
    pub fn search(
        &self,
        within: Option<&Peripheral>,
        query: &str,
        offset: usize,
    ) -> Result<Page, Error> {
        let query = query.trim().to_lowercase();
        let mut found = Collector {
            query: &query,
            window: offset..offset.saturating_add(PAGE),
            total: 0,
            hits: Vec::new(),
        };
        let all = self.peripherals();
        let scope = match within {
            Some(p) => std::slice::from_ref(p),
            None => all,
        };
        for p in scope.iter().filter(|_| !query.is_empty()) {
            let instance = || p.name.clone();
            found.offer(&p.name, || Hit::Peripheral {
                instance: instance(),
                address: p.address,
            });
            for pin in &p.pins {
                found.offer(&format!("{}.{} {}", p.name, pin.signal, pin.pin), || {
                    Hit::Pin {
                        instance: instance(),
                        pin: pin.clone(),
                    }
                });
            }
            for request in &p.dma {
                found.offer(&format!("{}.{}", p.name, request.signal), || Hit::Dma {
                    instance: instance(),
                    request: request.clone(),
                });
            }
            for route in &p.interrupts {
                let text = format!("{}.{} {}", p.name, route.signal, route.interrupt);
                found.offer(&text, || Hit::Interrupt {
                    instance: instance(),
                    route: route.clone(),
                    number: self.interrupt_number(&route.interrupt),
                });
            }
            for register in self.registers(p)? {
                let path = format!("{}.{}", p.name, register.name);
                found.offer(&path, || Hit::Register {
                    instance: instance(),
                    address: p.address,
                    register: register.clone(),
                });
                for field in self.fields(p, &register)? {
                    found.offer(&format!("{path}.{}", field.name), || Hit::Field {
                        instance: instance(),
                        register: register.name.clone(),
                        field: field.clone(),
                    });
                }
            }
        }
        let end = offset.saturating_add(found.hits.len());
        Ok(Page {
            total: found.total,
            offset,
            next_offset: (!found.hits.is_empty() && end < found.total).then_some(end),
            hits: found.hits,
        })
    }
}
