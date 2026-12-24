//! Synchronous host state for one finite preview. The caller admits the
//! input, authorizes every operation, and reserves space for each selected
//! boundary, one edit and one temporary verification run.
use clinker_exec::preview::*;
use std::time::Instant;

pub enum View {
    Baseline(usize),
    RouteFailures(usize, Option<std::num::NonZeroU64>),
    Outcomes(usize, Option<std::num::NonZeroU64>),
    WithOrigins(usize),
    Input(usize, std::num::NonZeroU64),
    #[cfg(test)]
    Edited(usize),
}

struct Frame<'a> {
    selection: Selection<'a>,
    capsule: Capsule,
}

impl Drop for Frame<'_> {
    fn drop(&mut self) {
        self.capsule.release();
    }
}

pub struct Paused<'a> {
    scope: Scope,
    revision: [u8; 32],
    deadline: Instant,
    originals: Vec<Frame<'a>>,
    edited: Option<(usize, Frame<'a>)>,
}

impl<'a> Paused<'a> {
    // Only the host chooses this fixed set. Never allocate slots from
    // browser input. An incomplete capture drops every prior frame.
    pub fn capture<const COUNT: usize>(
        selections: [Selection<'a>; COUNT],
        input: Snapshot<'_>,
        access: &Access<'_>,
        deadline: Instant,
        scratch: &mut [u8],
    ) -> Result<Self, Error> {
        scratch.fill(0);
        if COUNT == 0 {
            return Err(Error::Incomplete);
        }
        let mut state = Self {
            scope: access.scope,
            revision: access.revision,
            deadline,
            originals: Vec::with_capacity(COUNT),
            edited: None,
        };
        for selection in selections {
            if Instant::now() >= deadline {
                return Err(Error::Expired);
            }
            let capsule = selection.capture(access, Snapshot { ..input }, scratch)?;
            state.originals.push(Frame { selection, capsule });
        }
        state.sweep(Instant::now())?;
        Ok(state)
    }

    pub fn close(&mut self) {
        self.edited = None;
        self.originals.clear();
    }

    // Called on idle ticks as well as around requests. The earliest
    // engine lease bounds the set even if the host deadline is later.
    pub fn sweep(&mut self, now: Instant) -> Result<(), Error> {
        let result = if self.originals.is_empty() {
            Err(Error::Released)
        } else if now >= self.deadline {
            Err(Error::Expired)
        } else {
            self.originals
                .iter_mut()
                .chain(self.edited.iter_mut().map(|(_, f)| f))
                .try_for_each(|frame| frame.capsule.sweep())
        };
        if result.is_err() {
            self.close();
        }
        result
    }

    fn authorize(&mut self, access: &Access<'_>) -> Result<(), Error> {
        self.sweep(Instant::now())?;
        if access.scope != self.scope {
            return Err(Error::Denied);
        }
        if access.revision != self.revision {
            return Err(Error::Incompatible);
        }
        Ok(())
    }

    pub fn begin_edit(&mut self, access: &Access<'_>) -> Result<(), Error> {
        self.authorize(access)?;
        self.edited = None;
        Ok(())
    }

    #[cfg(test)]
    pub fn edit(
        &mut self,
        index: usize,
        candidate: Result<Selection<'a>, Error>,
        access: &Access<'_>,
        read: &mut [u8],
        write: &mut [u8],
    ) -> Result<(), Error> {
        let frame = self.replay(index, candidate, access, read, write)?;
        self.edited = Some((index, frame));
        Ok(())
    }

    fn replay<'b>(
        &mut self,
        index: usize,
        candidate: Result<Selection<'b>, Error>,
        access: &Access<'_>,
        read: &mut [u8],
        write: &mut [u8],
    ) -> Result<Frame<'b>, Error> {
        read.fill(0);
        write.fill(0);
        self.begin_edit(access)?;
        let selection = candidate?;
        let original = self.originals.get_mut(index).ok_or(Error::Incompatible)?;
        let result =
            original
                .selection
                .compare(&mut original.capsule, access, &selection, read, write);
        self.sweep(Instant::now())?;
        Ok(Frame {
            selection,
            capsule: result?,
        })
    }

    // A freshly compiled edit can borrow a short-lived program. Keep only its
    // permitted display projection when returning to the command loop.
    pub(super) fn with_edit<T>(
        &mut self,
        index: usize,
        candidate: Result<Selection<'_>, Error>,
        access: &Access<'_>,
        read: &mut [u8],
        output: &mut [u8],
        inspect: impl FnOnce(
            &Selection<'_>,
            &mut Capsule,
            &mut [u8],
            &mut [u8],
        ) -> Result<T, super::comparison::Problem>,
    ) -> Result<T, super::comparison::Problem> {
        let mut frame = self.replay(index, candidate, access, read, output)?;
        let result = inspect(&frame.selection, &mut frame.capsule, read, output);
        output.fill(0);
        self.sweep(Instant::now())?;
        result
    }

    /// Only the original stage is retained. A continuation can have two
    /// different inputs, so never reuse this page for a downstream step.
    pub(super) fn ingress(
        &mut self,
        access: &Access<'_>,
        fields: &[&str],
        limit: std::num::NonZeroU64,
        output: &mut [u8],
    ) -> Result<super::observed::Observations, super::comparison::Problem> {
        output.fill(0);
        self.authorize(access)?;
        let [frame] = self.originals.as_mut_slice() else {
            return Err(super::comparison::Problem::Unsupported);
        };
        // Assigned test sources authorize these names on both sides of
        // the stage. Input terminal zero is independent of the output port.
        let grants = fields
            .iter()
            .map(|field| Grant { terminal: 0, field })
            .collect::<Vec<_>>();
        let page = frame.selection.inspect_ingress(
            &mut frame.capsule,
            access,
            Display {
                terminal: 0,
                grants: &grants,
                limit,
            },
            &mut [0; 16384],
            output,
        )?;
        let result = super::observed::Observations::decode(page, 0, fields);
        output.fill(0);
        result
    }

    pub fn inspect<'b>(
        &mut self,
        view: View,
        access: &Access<'_>,
        display: Display<'_>,
        read: &mut [u8],
        output: &'b mut [u8],
    ) -> Result<Page<'b>, Error> {
        read.fill(0);
        output.fill(0);
        self.authorize(access)?;
        let frame = match view {
            View::RouteFailures(index, _)
            | View::Outcomes(index, _)
            | View::Baseline(index)
            | View::WithOrigins(index)
            | View::Input(index, _) => self.originals.get_mut(index),
            #[cfg(test)]
            View::Edited(index) => self
                .edited
                .as_mut()
                .filter(|(i, _)| *i == index)
                .map(|(_, f)| f),
        }
        .ok_or(Error::Incompatible)?;
        let page = match view {
            View::RouteFailures(_, input) => frame.selection.inspect_route_failures(
                &mut frame.capsule,
                access,
                display.limit,
                input,
                read,
                output,
            ),
            View::Outcomes(_, input) => frame.selection.inspect_outcomes(
                &mut frame.capsule,
                access,
                display,
                input,
                read,
                output,
            ),
            View::WithOrigins(_) => frame.selection.inspect_with_origins(
                &mut frame.capsule,
                access,
                display,
                read,
                output,
            ),
            View::Input(_, input) => frame.selection.inspect_input(
                &mut frame.capsule,
                access,
                InputDisplay { input, display },
                read,
                output,
            ),
            _ => frame
                .selection
                .inspect(&mut frame.capsule, access, display, read, output),
        };
        let metadata = page.map(|p| (p.json.len(), p.events, p.restricted, p.end));
        self.finish(metadata, output)
    }

    fn finish<'b>(
        &mut self,
        metadata: Result<(usize, u64, bool, End), Error>,
        output: &'b mut [u8],
    ) -> Result<Page<'b>, Error> {
        if let Err(error) = self.sweep(Instant::now()) {
            output.fill(0);
            return Err(error);
        }
        let (used, events, restricted, end) = metadata?;
        Ok(Page {
            json: &output[..used],
            events,
            restricted,
            end,
        })
    }
}

#[test]
fn released_session_rejects_late_edits_and_clears_scratch() {
    let access = Access {
        scope: Scope {
            user: [1; 32],
            session: [2; 32],
            workspace: [3; 32],
        },
        revision: [4; 32],
        cancel: &Cancel::default(),
    };
    let mut closed = Paused {
        scope: access.scope,
        revision: access.revision,
        deadline: Instant::now(),
        originals: vec![],
        edited: None,
    };
    let (mut read, mut write) = ([1; 16], [2; 16]);
    assert!(matches!(
        closed.edit(0, Err(Error::Incompatible), &access, &mut read, &mut write),
        Err(Error::Released)
    ));
    assert_eq!((read, write), ([0; 16], [0; 16]));
    for view in [
        View::WithOrigins(0),
        View::Edited(0),
        View::Input(0, std::num::NonZeroU64::MIN),
    ] {
        read.fill(1);
        write.fill(2);
        let display = Display {
            terminal: 0,
            grants: &[],
            limit: std::num::NonZeroU64::MIN,
        };
        assert!(matches!(
            closed.inspect(view, &access, display, &mut read, &mut write),
            Err(Error::Released)
        ));
        assert_eq!((read, write), ([0; 16], [0; 16]));
    }
}
