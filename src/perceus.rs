//! Reference-count insertion strategies.
//!
//! - **Naive** (the baseline): every owned use of a slot dups it; a slot's old value is dropped
//!   when it is overwritten and every slot is dropped when the function returns. This is what
//!   a straightforward RC implementation (or C++ `shared_ptr` by value) does.
//! - **Perceus** (Reinking, Xie, de Moura, Leijen — PLDI 2021), adapted to this IR:
//!   * liveness-driven: the last owned use of a slot is a *move* (no dup); a slot whose last use
//!     is a read is dropped right after that read; dead definitions are dropped at once;
//!     branches drop what they don't use at their start (with a fixpoint for loops);
//!   * unused pattern binders are not bound at all (no dup + drop pair);
//!   * optional **borrow inference**: a parameter that is only ever read is passed borrowed,
//!     so the caller neither dups it nor does the callee drop it.

use crate::ir::*;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Strategy {
    Naive,
    /// `reuse`: drop-reuse (FBIP) — a dying constructor's memory is reused by the next allocation.
    Perceus { borrow: bool, reuse: bool },
}

type Set = BTreeSet<Slot>;

pub fn prepare(p: &IrProgram, strategy: Strategy) -> IrProgram {
    let mut p = p.clone();
    match strategy {
        Strategy::Naive => {
            for f in &mut p.fns {
                let is_var = f.is_var.clone();
                naive_ops(&mut f.body, &is_var);
            }
        }
        Strategy::Perceus { borrow, reuse } => {
            p.drop_specialization = reuse;
            if borrow {
                infer_borrows(&mut p, reuse);
            }
            for f in &mut p.fns {
                let no_drop: HashSet<Slot> = (0..f.n_params).filter(|&i| f.borrowed[i]).map(|i| i as Slot).collect();
                let mut uses = HashMap::new();
                let mut defs_n = HashMap::new();
                count_uses_defs(&f.body, &mut uses, &mut defs_n);
                let ins = Ins { no_drop: RefCell::new(no_drop), borrow, uses, defs_n };
                let mut body = std::mem::take(&mut f.body);
                if borrow {
                    // Element reads from a borrowed parameter (or from such an element) can borrow too:
                    // the parameter outlives the whole call, so the element does as well.
                    let mut roots: HashSet<Slot> = (0..f.n_params).filter(|&i| f.borrowed[i]).map(|i| i as Slot).collect();
                    let snapshot = body.clone();
                    mark_borrowed_param_elements(&mut body, &snapshot, &ins, &mut roots);
                    mark_borrowed_local_elements(&mut body, &snapshot, &ins);
                }
                let (mut body, live_in) = ins.seq(body, &Set::new(), &Exits::default());
                if reuse {
                    mark_takes(&mut body);
                    // a `for` loop's own list (owned, never visible to the program) gives each
                    // element up as the loop reads it: no dup, no later drop of a shared copy
                    let own_lists: HashSet<Slot> = (0..f.n_slots).filter(|&s| f.slot_names[s as usize] == "for.list" && !ins.no_drop.borrow().contains(&s)).collect();
                    let counters: HashSet<Slot> = (0..f.n_slots).filter(|&s| f.slot_names[s as usize] == "for.i").collect();
                    mark_for_takes(&mut body, &own_lists, &counters);
                }
                // owned parameters that are never used are dropped on entry
                let mut entry: Vec<Op> = (0..f.n_params as Slot).filter(|s| !live_in.contains(s) && ins.droppable(*s)).map(|slot| Op::Drop { slot }).collect();
                entry.append(&mut body);
                f.body = entry;
                for s in ins.no_drop.borrow().iter() {
                    f.borrowed_slots[*s as usize] = true;
                }
                if reuse {
                    let mut next = f.n_slots;
                    let scalars: HashSet<Slot> = f.slot_types.iter().enumerate().filter(|(_, r)| r.scalar()).map(|(i, _)| i as Slot).collect();
                    pair_reuse(&mut f.body, &mut next, &scalars);
                    for k in f.n_slots..next {
                        f.slot_names.push(format!("reuse.{}", k));
                        f.is_var.push(false);
                        f.borrowed_slots.push(false);
                        f.slot_types.push(crate::types::Repr::Any);
                    }
                    f.n_slots = next;
                }
            }
        }
    }
    p
}

// ---------------- naive ----------------

/// Naive: every owned use of a named variable dups it; temporaries (used once) are moved.
fn naive_ops(ops: &mut [Op], is_var: &[bool]) {
    for op in ops {
        match op {
            Op::If { then, els, .. } => {
                naive_ops(then, is_var);
                naive_ops(els, is_var);
            }
            Op::Loop { body } => naive_ops(body, is_var),
            Op::Match { arms, .. } => arms.iter_mut().for_each(|(_, b)| naive_ops(b, is_var)),
            other => {
                for a in args_mut(other) {
                    if a.mode == Mode::Own {
                        a.mode = if is_var[a.slot as usize] { Mode::Copy } else { Mode::Move };
                    }
                }
            }
        }
    }
}

// ---------------- borrow inference ----------------

fn collect_owned(ops: &[Op], borrowed: &[Vec<bool>], out: &mut HashSet<Slot>) {
    for op in ops {
        match op {
            Op::If { then, els, .. } => {
                collect_owned(then, borrowed, out);
                collect_owned(els, borrowed, out);
            }
            Op::Loop { body } => collect_owned(body, borrowed, out),
            Op::Match { arms, .. } => arms.iter().for_each(|(_, b)| collect_owned(b, borrowed, out)),
            Op::Call { func, args, .. } => {
                for (i, a) in args.iter().enumerate() {
                    if a.mode == Mode::Own && !borrowed[*func][i] {
                        out.insert(a.slot);
                    }
                }
            }
            Op::SetIndex { list, .. } => {
                out.insert(*list);
                if let Op::SetIndex { val, .. } = op {
                    if val.mode == Mode::Own {
                        out.insert(val.slot);
                    }
                }
            }
            other => {
                let mut o = other.clone();
                for a in args_mut(&mut o) {
                    if a.mode == Mode::Own {
                        out.insert(a.slot);
                    }
                }
            }
        }
    }
}

/// Slots passed as the function argument of a grid/sum call (which never retains it).
fn higher_order_sinks(ops: &[Op], out: &mut HashSet<Slot>) {
    for op in ops {
        match op {
            Op::Builtin { name, args, .. } if (*name == "grid" || *name == "sum") && args.len() == 3 => {
                out.insert(args[2].slot);
            }
            Op::Builtin { name, args, .. } if *name == "par_map" && args.len() == 2 => {
                out.insert(args[0].slot);
            }
            Op::If { then, els, .. } => {
                higher_order_sinks(then, out);
                higher_order_sinks(els, out);
            }
            Op::Loop { body } => higher_order_sinks(body, out),
            Op::Match { arms, .. } => arms.iter().for_each(|(_, b)| higher_order_sinks(b, out)),
            _ => {}
        }
    }
}

fn mark_lent(ops: &mut [Op], lendable: &HashSet<Slot>, sinks: &HashSet<Slot>, uses: &HashMap<Slot, usize>, defs_n: &HashMap<Slot, usize>) {
    for op in ops.iter_mut() {
        match op {
            Op::Closure { dst, caps, lent, .. } => {
                let ok = sinks.contains(dst)
                    && uses.get(dst) == Some(&1)
                    && defs_n.get(dst) == Some(&1)
                    && !caps.is_empty()
                    && caps.iter().all(|c| lendable.contains(&c.slot));
                *lent = ok;
                let m = if ok { Mode::Bor } else { Mode::Own };
                caps.iter_mut().for_each(|c| c.mode = m);
            }
            Op::If { then, els, .. } => {
                mark_lent(then, lendable, sinks, uses, defs_n);
                mark_lent(els, lendable, sinks, uses, defs_n);
            }
            Op::Loop { body } => mark_lent(body, lendable, sinks, uses, defs_n),
            Op::Match { arms, .. } => arms.iter_mut().for_each(|(_, b)| mark_lent(b, lendable, sinks, uses, defs_n)),
            _ => {}
        }
    }
}

fn set_call_modes(ops: &mut [Op], borrowed: &[Vec<bool>]) {
    for op in ops {
        match op {
            Op::If { then, els, .. } => {
                set_call_modes(then, borrowed);
                set_call_modes(els, borrowed);
            }
            Op::Loop { body } => set_call_modes(body, borrowed),
            Op::Match { arms, .. } => arms.iter_mut().for_each(|(_, b)| set_call_modes(b, borrowed)),
            Op::Call { func, args, .. } => {
                for (i, a) in args.iter_mut().enumerate() {
                    if borrowed[*func][i] {
                        a.mode = Mode::Bor;
                    }
                }
            }
            _ => {}
        }
    }
}

/// Optimistic fixpoint: start with every eligible parameter borrowed, and demote any parameter
/// that is used in an owning position (including being passed to another function's owned param).
pub fn infer_borrows(p: &mut IrProgram, reuse: bool) {
    for f in &mut p.fns {
        f.borrowed = f.may_borrow.clone();
        if reuse {
            // Lean's rule: a parameter that is matched and rebuilt stays owned, so its cell can be reused.
            let mut cands = HashSet::new();
            reuse_candidates(&f.body, &mut cands);
            for i in 0..f.n_params {
                if cands.contains(&(i as Slot)) {
                    f.borrowed[i] = false;
                }
            }
        }
    }
    loop {
        let snapshot: Vec<Vec<bool>> = p.fns.iter().map(|f| f.borrowed.clone()).collect();
        let mut changed = false;
        for f in &mut p.fns {
            // Closures handed straight to grid/sum whose captures are borrowed params or scalars
            // borrow their environment; this is re-decided as params lose borrowed status.
            let mut uses = HashMap::new();
            let mut defs_n = HashMap::new();
            count_uses_defs(&f.body, &mut uses, &mut defs_n);
            let mut lendable: HashSet<Slot> = (0..f.n_params).filter(|&i| f.borrowed[i]).map(|i| i as Slot).collect();
            for (i, r) in f.slot_types.iter().enumerate() {
                if r.scalar() {
                    lendable.insert(i as Slot);
                }
            }
            let mut sinks = HashSet::new();
            higher_order_sinks(&f.body, &mut sinks);
            mark_lent(&mut f.body, &lendable, &sinks, &uses, &defs_n);
            let mut owned = HashSet::new();
            collect_owned(&f.body, &snapshot, &mut owned);
            for i in 0..f.n_params {
                if f.borrowed[i] && owned.contains(&(i as Slot)) {
                    f.borrowed[i] = false;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    let borrowed: Vec<Vec<bool>> = p.fns.iter().map(|f| f.borrowed.clone()).collect();
    for f in &mut p.fns {
        set_call_modes(&mut f.body, &borrowed);
    }
}

// ---------------- drop-reuse (FBIP) ----------------

/// Some path through `ops` builds a constructor with `arity` fields (looking into if/match
/// branches, so `if x < v: Node(..) else: Node(..)` counts, as in Koka's tree insert).
fn allocates(ops: &[Op], arity: usize) -> bool {
    ops.iter().any(|op| match op {
        Op::Ctor { fields, .. } => fields.len() == arity,
        Op::If { then, els, .. } => allocates(then, arity) || allocates(els, arity),
        Op::Match { arms, .. } => arms.iter().any(|(_, b)| allocates(b, arity)),
        _ => false,
    })
}

fn pat_arity(p: &Pat) -> usize {
    match p {
        Pat::Ctor(_, subs) => subs.len(),
        _ => 0,
    }
}

/// Slots matched by a `match` where some arm `C(k fields)` allocates a constructor with k fields
/// at its top level: the matched cell has the right size to be reused.
fn reuse_candidates(ops: &[Op], out: &mut HashSet<Slot>) {
    for op in ops {
        match op {
            Op::Match { scrut, arms, .. } => {
                if arms.iter().any(|(p, b)| pat_arity(p) > 0 && allocates(b, pat_arity(p))) {
                    out.insert(scrut.slot);
                }
                arms.iter().for_each(|(_, b)| reuse_candidates(b, out));
            }
            Op::If { then, els, .. } => {
                reuse_candidates(then, out);
                reuse_candidates(els, out);
            }
            Op::Loop { body } => reuse_candidates(body, out),
            _ => {}
        }
    }
}

/// Can control leave the current sequence from inside this op (return, or break out of it)?
fn escapes(op: &Op, in_loop: bool) -> bool {
    match op {
        Op::Ret { .. } => true,
        Op::Break | Op::Continue => !in_loop,
        Op::Loop { body } => body.iter().any(|o| escapes(o, true)),
        Op::If { then, els, .. } => then.iter().chain(els.iter()).any(|o| escapes(o, in_loop)),
        Op::Match { arms, .. } => arms.iter().any(|(_, b)| b.iter().any(|o| escapes(o, in_loop))),
        _ => false,
    }
}

/// Pair each allocation with the nearest earlier drop in the same sequence (no escape between),
/// turning `drop x ... C(..)` into `tok = drop-reuse x ... C(..) @reuse tok`.
/// Whether reuse actually happens is decided at run time (unique? same size?), so pairing is safe.
fn pair_reuse(ops: &mut Vec<Op>, next: &mut Slot, scalars: &HashSet<Slot>) {
    pair_reuse_hint(ops, next, None, scalars)
}

/// `hint`: inside a match arm `C(k fields)`, the scrutinee slot and k — prefer reusing that cell.
fn pair_reuse_hint(ops: &mut Vec<Op>, next: &mut Slot, hint: Option<(Slot, usize)>, scalars: &HashSet<Slot>) {
    for op in ops.iter_mut() {
        match op {
            Op::If { then, els, .. } => {
                pair_reuse_hint(then, next, None, scalars);
                pair_reuse_hint(els, next, None, scalars);
            }
            Op::Loop { body } => pair_reuse_hint(body, next, None, scalars),
            Op::Match { scrut, arms, .. } => {
                let sc = scrut.slot;
                arms.iter_mut().for_each(|(p, b)| {
                    let k = pat_arity(p);
                    pair_reuse_hint(b, next, if k > 0 { Some((sc, k)) } else { None }, scalars)
                })
            }
            _ => {}
        }
    }
    for j in 0..ops.len() {
        let arity = match &ops[j] {
            Op::Ctor { fields, reuse: None, .. } if !fields.is_empty() => fields.len(),
            _ => continue,
        };
        // Search back to the nearest escape; prefer the scrutinee's drop when sizes match.
        let mut nearest = None;
        let mut preferred = None;
        let mut i = j;
        while i > 0 {
            i -= 1;
            if let Op::Drop { slot } = ops[i] {
                if scalars.contains(&slot) {
                    // an unboxed scalar has no cell to reuse
                } else if nearest.is_none() {
                    nearest = Some(i);
                }
                if !scalars.contains(&slot) && hint == Some((slot, arity)) {
                    preferred = Some(i);
                    break;
                }
            }
            if escapes(&ops[i], false) {
                break;
            }
        }
        let found = preferred.or(nearest);
        if let Some(i) = found {
            let tok = *next;
            *next += 1;
            if let Op::Drop { slot } = ops[i] {
                ops[i] = Op::DropReuse { slot, token: tok };
            }
            if let Op::Ctor { reuse, .. } = &mut ops[j] {
                *reuse = Some(tok);
            }
        }
    }    // The scrutinee's cell, when the rebuild happens in *both* branches of a later `if`
    // (`if x < v: Node(insert(l, x), v, r) else: Node(l, v, insert(r, x))`): one token serves
    // both branches, since exactly one of them runs.
    if let Some((sc, arity)) = hint {
        let Some(i) = ops.iter().position(|o| matches!(o, Op::Drop { slot } if *slot == sc)) else { return };
        if scalars.contains(&sc) {
            return;
        }
        let mut j = i + 1;
        while j < ops.len() {
            if let Op::If { then, els, .. } = &ops[j] {
                if let (Some(a), Some(b)) = (first_free_ctor(then, arity), first_free_ctor(els, arity)) {
                    let tok = *next;
                    *next += 1;
                    ops[i] = Op::DropReuse { slot: sc, token: tok };
                    if let Op::If { then, els, .. } = &mut ops[j] {
                        for (body, k) in [(then, a), (els, b)] {
                            if let Op::Ctor { reuse, .. } = &mut body[k] {
                                *reuse = Some(tok);
                            }
                        }
                    }
                    return;
                }
            }
            if escapes(&ops[j], false) || matches!(&ops[j], Op::Ctor { fields, .. } if fields.len() == arity) {
                return;
            }
            j += 1;
        }
    }
}

/// Index of the first top-level, not yet paired constructor with `arity` fields, if it is reached
/// on every path through `ops` before any escape.
fn first_free_ctor(ops: &[Op], arity: usize) -> Option<usize> {
    for (k, o) in ops.iter().enumerate() {
        match o {
            Op::Ctor { fields, reuse: None, .. } if fields.len() == arity => return Some(k),
            Op::Ctor { fields, .. } if fields.len() == arity => return None,
            _ if escapes(o, false) => return None,
            _ => {}
        }
    }
    None
}

// ---------------- liveness-driven insertion ----------------

/// The operands of a non-structured op, in evaluation order.
pub fn args_mut(op: &mut Op) -> Vec<&mut Arg> {
    match op {
        Op::Mov { src, .. } => vec![src],
        Op::Bin { a, b, .. } => vec![a, b],
        Op::Un { a, .. } => vec![a],
        Op::List { items, .. } => items.iter_mut().collect(),
        Op::Ctor { fields, .. } => fields.iter_mut().collect(),
        Op::Call { args, .. } | Op::Builtin { args, .. } => args.iter_mut().collect(),
        Op::CallVal { f, args, .. } => {
            let mut v = vec![f];
            v.extend(args.iter_mut());
            v
        }
        Op::Push { list, item, .. } => vec![list, item],
        Op::Index { base, idx, .. } => vec![base, idx],
        Op::SetIndex { idx, val, .. } => vec![idx, val],
        Op::Closure { caps, .. } => caps.iter_mut().collect(),
        Op::Ret { val } => vec![val],
        Op::If { cond, .. } => vec![cond],
        Op::Match { scrut, .. } => vec![scrut],
        _ => vec![],
    }
}

/// `t = xs[i]; ...; xs[i] = v` in one straight-line sequence, with nothing in between touching `xs`
/// or redefining `i`: the read may move the element out when `xs` is unique (see `Op::Index::take`).
fn mark_takes(ops: &mut [Op]) {
    for k in 0..ops.len() {
        match &mut ops[k] {
            Op::If { then, els, .. } => {
                mark_takes(then);
                mark_takes(els);
                continue;
            }
            Op::Match { arms, .. } => {
                arms.iter_mut().for_each(|(_, b)| mark_takes(b));
                continue;
            }
            Op::Loop { body } => {
                mark_takes(body);
                continue;
            }
            _ => {}
        }
        let (base, idx) = match &ops[k] {
            Op::Index { base, idx, borrow: false, .. } => (base.slot, idx.slot),
            _ => continue,
        };
        let mut found = false;
        for j in k + 1..ops.len() {
            let mut op = ops[j].clone();
            if let Op::SetIndex { list, idx: i2, .. } = &op {
                if *list == base && i2.slot == idx {
                    found = true;
                    break;
                }
            }
            // the list dies next (`let x = xs[i]` as its last use): a unique list can give the
            // element up instead of sharing it, since nothing will see the hole
            if matches!(&op, Op::Drop { slot } if *slot == base) {
                found = true;
                break;
            }
            if take_blocked(&mut op, base, idx) {
                break;
            }
        }
        if found {
            if let Op::Index { take, .. } = &mut ops[k] {
                *take = true;
            }
        }
    }
}

fn mark_for_takes(ops: &mut [Op], lists: &HashSet<Slot>, counters: &HashSet<Slot>) {
    for op in ops {
        match op {
            Op::Index { base, idx, borrow: false, take, .. } if lists.contains(&base.slot) && counters.contains(&idx.slot) => *take = true,
            Op::If { then, els, .. } => {
                mark_for_takes(then, lists, counters);
                mark_for_takes(els, lists, counters);
            }
            Op::Match { arms, .. } => arms.iter_mut().for_each(|(_, b)| mark_for_takes(b, lists, counters)),
            Op::Loop { body } => mark_for_takes(body, lists, counters),
            _ => {}
        }
    }
}

/// `op` reads or writes the list, redefines the index, or can leave the sequence early (which
/// would expose the hole left by a take).
fn take_blocked(op: &mut Op, base: Slot, idx: Slot) -> bool {
    match op {
        Op::Loop { .. } | Op::Break | Op::Continue | Op::Ret { .. } => true,
        Op::If { cond, then, els } => cond.slot == base || then.iter_mut().chain(els.iter_mut()).any(|o| take_blocked(o, base, idx)),
        Op::Match { scrut, arms, .. } => {
            fn binds(p: &Pat, s: Slot) -> bool {
                match p {
                    Pat::Bind(b) | Pat::BindBor(b) => *b == s,
                    Pat::Ctor(_, subs) => subs.iter().any(|q| binds(q, s)),
                    _ => false,
                }
            }
            let binds_clash = arms.iter().any(|(p, _)| binds(p, base) || binds(p, idx));
            scrut.slot == base || binds_clash || arms.iter_mut().any(|(_, b)| b.iter_mut().any(|o| take_blocked(o, base, idx)))
        }
        _ => {
            args_mut(op).iter().any(|a| a.slot == base)
                || defs(op).iter().any(|d| *d == base || *d == idx)
                || matches!(op, Op::Drop { slot } | Op::DropReuse { slot, .. } if *slot == base || *slot == idx)
        }
    }
}

pub fn defs(op: &Op) -> Vec<Slot> {
    match op {
        Op::Lit { dst, .. }
        | Op::Mov { dst, .. }
        | Op::Bin { dst, .. }
        | Op::Un { dst, .. }
        | Op::List { dst, .. }
        | Op::Ctor { dst, .. }
        | Op::Call { dst, .. }
        | Op::CallVal { dst, .. }
        | Op::Builtin { dst, .. }
        | Op::Push { dst, .. }
        | Op::Index { dst, .. }
        | Op::Closure { dst, .. }
        | Op::FnVal { dst, .. }
        | Op::CtorFn { dst, .. }
        | Op::BuiltinVal { dst, .. } => vec![*dst],
        Op::SetIndex { list, .. } => vec![*list],
        _ => vec![],
    }
}

fn pat_binds(p: &mut Pat, live: &mut Set) {
    match p {
        Pat::BindBor(s) => {
            if live.contains(s) {
                live.remove(s);
            } else {
                *p = Pat::Wild;
            }
        }
        Pat::Bind(s) => {
            if live.contains(s) {
                live.remove(s);
            } else {
                *p = Pat::Wild; // unused binder: don't bind (saves a dup and a drop)
            }
        }
        Pat::Ctor(_, subs) => subs.iter_mut().for_each(|q| pat_binds(q, live)),
        _ => {}
    }
}

// ---------- helpers for the borrowing optimizations ----------

fn visit_args(ops: &[Op], f: &mut impl FnMut(&Arg)) {
    for op in ops {
        let mut o = op.clone();
        for a in args_mut(&mut o) {
            f(a);
        }
        match op {
            Op::If { then, els, .. } => {
                visit_args(then, f);
                visit_args(els, f);
            }
            Op::Loop { body } => visit_args(body, f),
            Op::Match { arms, .. } => arms.iter().for_each(|(_, b)| visit_args(b, f)),
            _ => {}
        }
    }
}

fn pat_slots(p: &Pat, out: &mut Vec<Slot>) {
    match p {
        Pat::Bind(s) | Pat::BindBor(s) => out.push(*s),
        Pat::Ctor(_, subs) => subs.iter().for_each(|q| pat_slots(q, out)),
        _ => {}
    }
}

fn visit_defs(ops: &[Op], f: &mut impl FnMut(Slot)) {
    for op in ops {
        defs(op).into_iter().for_each(&mut *f);
        match op {
            Op::If { then, els, .. } => {
                visit_defs(then, f);
                visit_defs(els, f);
            }
            Op::Loop { body } => visit_defs(body, f),
            Op::Match { arms, .. } => {
                for (p, b) in arms {
                    let mut v = Vec::new();
                    pat_slots(p, &mut v);
                    v.into_iter().for_each(&mut *f);
                    visit_defs(b, f);
                }
            }
            _ => {}
        }
    }
}

fn count_uses_defs(ops: &[Op], uses: &mut HashMap<Slot, usize>, defs_n: &mut HashMap<Slot, usize>) {
    visit_args(ops, &mut |a| *uses.entry(a.slot).or_insert(0) += 1);
    visit_defs(ops, &mut |s| *defs_n.entry(s).or_insert(0) += 1);
}

/// Every use of `s` in `ops` only reads it, and `ops` never redefines it.
fn only_reads(ops: &[Op], s: Slot) -> bool {
    let mut ok = true;
    visit_args(ops, &mut |a| {
        if a.slot == s && a.mode != Mode::Bor {
            ok = false
        }
    });
    visit_defs(ops, &mut |d| {
        if d == s {
            ok = false
        }
    });
    ok
}

fn defines(ops: &[Op], s: Slot) -> bool {
    let mut found = false;
    visit_defs(ops, &mut |d| {
        if d == s {
            found = true
        }
    });
    found
}

fn uses_in(ops: &[Op], s: Slot) -> usize {
    let mut n = 0;
    visit_args(ops, &mut |a| {
        if a.slot == s {
            n += 1
        }
    });
    n
}

fn mark_borrowed_binders(p: &mut Pat, body: &[Op], no_drop: &mut HashSet<Slot>) {
    match p {
        Pat::Bind(s) if only_reads(body, *s) => {
            no_drop.insert(*s);
            *p = Pat::BindBor(*s);
        }
        Pat::Ctor(_, subs) => subs.iter_mut().for_each(|q| mark_borrowed_binders(q, body, no_drop)),
        _ => {}
    }
}

/// Can these ops leave the loop on some path (`break` at this level, or `return` anywhere)?
/// After an element read, such a path may free the list while the element borrowed from it is
/// still in use, so an element read with one after it isn't borrowed (it is taken or shared).
/// (The loop's own end-of-list test comes before the read, so it doesn't count.)
fn leaves_loop(ops: &[Op], nested: bool) -> bool {
    ops.iter().any(|op| match op {
        Op::Ret { .. } => true,
        Op::Break => !nested,
        Op::If { then, els, .. } => leaves_loop(then, nested) || leaves_loop(els, nested),
        Op::Match { arms, .. } => arms.iter().any(|(_, b)| leaves_loop(b, nested)),
        Op::Loop { body } => leaves_loop(body, true),
        _ => false,
    })
}

/// Inside a loop body: element reads `x = list[i]` that can borrow instead of dup. `exit_after`:
/// the code after these ops (in the enclosing sequences) can leave the loop.
fn mark_borrowed_elements(ops: &mut [Op], loop_body: &[Op], ins: &Ins, exit_after: bool) {
    // can the rest of this sequence, from each op on, leave the loop?
    let mut tail = vec![exit_after; ops.len() + 1];
    for k in (0..ops.len()).rev() {
        tail[k] = tail[k + 1] || leaves_loop(std::slice::from_ref(&ops[k]), false);
    }
    for (k, op) in ops.iter_mut().enumerate() {
        let after = tail[k + 1];
        match op {
            Op::Index { dst, base, borrow, .. } => {
                let d = *dst;
                let ok = !after
                    && ins.defs_n.get(&d) == Some(&1)
                    && ins.uses.get(&d).copied().unwrap_or(0) == uses_in(loop_body, d)
                    && reads_only_except_def(loop_body, d)
                    && !defines(loop_body, base.slot);
                if ok {
                    *borrow = true;
                    ins.no_drop.borrow_mut().insert(d);
                }
            }
            Op::If { then, els, .. } => {
                mark_borrowed_elements(then, loop_body, ins, after);
                mark_borrowed_elements(els, loop_body, ins, after);
            }
            Op::Match { arms, .. } => arms.iter_mut().for_each(|(_, b)| mark_borrowed_elements(b, loop_body, ins, after)),
            _ => {} // nested loops handle their own bodies
        }
    }
}

/// Function-wide: `x = p[i]` where `p` is a borrowed parameter (transitively) and `x` is only read.
fn mark_borrowed_param_elements(ops: &mut [Op], fn_body: &[Op], ins: &Ins, roots: &mut HashSet<Slot>) {
    for op in ops.iter_mut() {
        match op {
            Op::Index { dst, base, borrow, .. } => {
                let d = *dst;
                let ok = roots.contains(&base.slot)
                    && ins.defs_n.get(&d) == Some(&1)
                    && reads_only_except_def(fn_body, d)
                    && !defines(fn_body, base.slot);
                if ok {
                    *borrow = true;
                    ins.no_drop.borrow_mut().insert(d);
                    roots.insert(d);
                }
            }
            Op::If { then, els, .. } => {
                mark_borrowed_param_elements(then, fn_body, ins, roots);
                mark_borrowed_param_elements(els, fn_body, ins, roots);
            }
            Op::Match { arms, .. } => arms.iter_mut().for_each(|(_, b)| mark_borrowed_param_elements(b, fn_body, ins, roots)),
            Op::Loop { body } => mark_borrowed_param_elements(body, fn_body, ins, roots),
            _ => {}
        }
    }
}

/// `x = xs[i]` with `xs` a local list: `x` can borrow the element when `x` is only read, and nothing
/// writes, moves or redefines `xs` from there to `x`'s last use, and `xs` is still used at or after
/// that point (so it can't be dropped while `x` is in use). `let b = bodies[i]` then costs no
/// reference-count traffic.
fn mark_borrowed_local_elements(ops: &mut [Op], fn_body: &[Op], ins: &Ins) {
    fn mentions(op: &Op, s: Slot) -> bool {
        let mut found = false;
        visit_args(std::slice::from_ref(op), &mut |a| {
            if a.slot == s {
                found = true
            }
        });
        found || defines(std::slice::from_ref(op), s)
    }
    fn disturbs(op: &Op, base: Slot) -> bool {
        let mut bad = defines(std::slice::from_ref(op), base);
        visit_args(std::slice::from_ref(op), &mut |a| {
            if a.slot == base && a.mode != Mode::Bor {
                bad = true
            }
        });
        bad || matches!(op, Op::Break | Op::Continue | Op::Ret { .. })
    }
    for k in 0..ops.len() {
        match &mut ops[k] {
            Op::If { then, els, .. } => {
                mark_borrowed_local_elements(then, fn_body, ins);
                mark_borrowed_local_elements(els, fn_body, ins);
                continue;
            }
            Op::Match { arms, .. } => {
                arms.iter_mut().for_each(|(_, b)| mark_borrowed_local_elements(b, fn_body, ins));
                continue;
            }
            Op::Loop { body } => {
                mark_borrowed_local_elements(body, fn_body, ins);
                continue;
            }
            _ => {}
        }
        let (dst, base) = match &ops[k] {
            Op::Index { dst, base, borrow: false, take: false, .. } => (*dst, base.slot),
            _ => continue,
        };
        if ins.defs_n.get(&dst) != Some(&1) || !reads_only_except_def(fn_body, dst) || ins.no_drop.borrow().contains(&base) {
            continue;
        }
        // `xs[i] = f(xs[i])` is a take (an owned, unique element is what makes updating it in place
        // possible): leave those to `mark_takes`
        let idx = match &ops[k] {
            Op::Index { idx, .. } => idx.slot,
            _ => unreachable!(),
        };
        if let Some(j) = ops[k + 1..].iter().position(|o| matches!(o, Op::SetIndex { list, idx: i2, .. } if *list == base && i2.slot == idx)) {
            if !ops[k + 1..k + 1 + j].iter().any(|o| mentions(o, base)) {
                continue;
            }
        }
        let Some(last) = (k + 1..ops.len()).rev().find(|&j| mentions(&ops[j], dst)) else { continue };
        let ok = (k + 1..=last).all(|j| !disturbs(&ops[j], base)) && (last..ops.len()).any(|j| mentions(&ops[j], base));
        if ok {
            if let Op::Index { borrow, .. } = &mut ops[k] {
                *borrow = true;
            }
            ins.no_drop.borrow_mut().insert(dst);
        }
    }
}

/// All uses of `s` are reads (the single definition is the Index being considered).
fn reads_only_except_def(ops: &[Op], s: Slot) -> bool {
    let mut ok = true;
    visit_args(ops, &mut |a| {
        if a.slot == s && a.mode != Mode::Bor {
            ok = false
        }
    });
    ok
}

/// What is live where a loop's `break` and `continue` go: after the loop, and at its head.
#[derive(Default)]
struct Exits {
    brk: Set,
    cont: Set,
}

struct Ins {
    no_drop: RefCell<HashSet<Slot>>,
    borrow: bool,
    uses: HashMap<Slot, usize>,
    defs_n: HashMap<Slot, usize>,
}

impl Ins {
    fn droppable(&self, s: Slot) -> bool {
        !self.no_drop.borrow().contains(&s)
    }

    fn seq(&self, ops: Vec<Op>, live_out: &Set, brk: &Exits) -> (Vec<Op>, Set) {
        let mut live = live_out.clone();
        let mut rev = Vec::new();
        for op in ops.into_iter().rev() {
            let (new_op, drops, lb) = self.one(op, &live, brk);
            for d in drops.into_iter().rev() {
                rev.push(Op::Drop { slot: d });
            }
            rev.push(new_op);
            live = lb;
        }
        rev.reverse();
        (rev, live)
    }

    fn prepend_drops(&self, ops: Vec<Op>, slots: impl IntoIterator<Item = Slot>) -> Vec<Op> {
        let mut v: Vec<Op> = slots.into_iter().filter(|s| self.droppable(*s)).map(|slot| Op::Drop { slot }).collect();
        v.extend(ops);
        v
    }

    fn one(&self, op: Op, live: &Set, brk: &Exits) -> (Op, Vec<Slot>, Set) {
        match op {
            // what is live where they jump to: after the loop, or at its head
            Op::Break => (Op::Break, vec![], brk.brk.clone()),
            Op::Continue => (Op::Continue, vec![], brk.cont.clone()),
            Op::Loop { mut body } => {
                if self.borrow {
                    let snapshot = body.clone();
                    mark_borrowed_elements(&mut body, &snapshot, self, false);
                }
                let mut h = Set::new();
                loop {
                    let (_, h2) = self.seq(body.clone(), &h, &Exits { brk: live.clone(), cont: h.clone() });
                    let h2: Set = h2.union(&h).copied().collect();
                    if h2 == h {
                        break;
                    }
                    h = h2;
                }
                let (b, _) = self.seq(body, &h, &Exits { brk: live.clone(), cont: h.clone() });
                (Op::Loop { body: b }, vec![], h)
            }
            Op::If { cond, then, els } => {
                let (t, lt) = self.seq(then, live, brk);
                let (e, le) = self.seq(els, live, brk);
                let all: Set = lt.union(&le).copied().collect();
                let c = cond.slot;
                let cond_dies = !all.contains(&c) && self.droppable(c);
                let extra = |l: &Set| -> Vec<Slot> {
                    let mut v: Vec<Slot> = all.difference(l).copied().collect();
                    if cond_dies {
                        v.push(c);
                    }
                    v
                };
                let t = self.prepend_drops(t, extra(&lt));
                let e = self.prepend_drops(e, extra(&le));
                let mut lb = all.clone();
                lb.insert(c);
                (Op::If { cond, then: t, els: e }, vec![], lb)
            }
            Op::Match { scrut, arms, sp } => {
                let mut done = Vec::new();
                let mut all = Set::new();
                let c0 = scrut.slot;
                // Binders may borrow from the scrutinee if it stays alive through every arm.
                let scrut_stays = !self.droppable(c0) || live.contains(&c0);
                for (mut p, body) in arms {
                    if self.borrow && scrut_stays && !defines(&body, c0) {
                        mark_borrowed_binders(&mut p, &body, &mut self.no_drop.borrow_mut());
                    }
                    let (b, mut la) = self.seq(body, live, brk);
                    pat_binds(&mut p, &mut la);
                    all.extend(la.iter().copied());
                    done.push((p, b, la));
                }
                let c = scrut.slot;
                let dies = !all.contains(&c) && self.droppable(c);
                let arms = done
                    .into_iter()
                    .map(|(p, b, la)| {
                        let mut v: Vec<Slot> = all.difference(&la).copied().collect();
                        if dies {
                            v.push(c);
                        }
                        (p, self.prepend_drops(b, v))
                    })
                    .collect();
                let mut lb = all;
                lb.insert(c);
                (Op::Match { scrut, arms, sp }, vec![], lb)
            }
            Op::Ret { mut val } => {
                val.mode = if self.droppable(val.slot) { Mode::Move } else { Mode::Copy };
                let lb: Set = [val.slot].into_iter().collect();
                (Op::Ret { val }, vec![], lb)
            }
            mut op => {
                let ds = defs(&op);
                let after: Set = live.iter().copied().filter(|s| !ds.contains(s)).collect();
                let mut drops: Vec<Slot> = ds.iter().copied().filter(|d| !live.contains(d) && self.droppable(*d)).collect();
                let inout = if let Op::SetIndex { list, .. } = &op { Some(*list) } else { None };

                let args = args_mut(&mut op);
                let bor_slots: Set = args.iter().filter(|a| a.mode == Mode::Bor).map(|a| a.slot).collect();
                let own_slots: Set = args.iter().filter(|a| a.mode == Mode::Own).map(|a| a.slot).collect();
                let mut lb = after.clone();
                for a in args.iter() {
                    lb.insert(a.slot);
                }
                // owned uses, right to left: the last one moves if nothing else needs the slot
                let mut later = Set::new();
                let mut moved = Set::new();
                for a in args.into_iter().rev() {
                    if a.mode != Mode::Own {
                        continue;
                    }
                    let s = a.slot;
                    let needed = after.contains(&s) || later.contains(&s) || bor_slots.contains(&s) || !self.droppable(s) || inout == Some(s);
                    a.mode = if needed { Mode::Copy } else { Mode::Move };
                    if !needed {
                        moved.insert(s);
                    }
                    later.insert(s);
                }
                // Any slot used here that is dead afterwards and was not moved must be dropped right
                // after the op. (Found by fuzzing: `f(x, x)` with one borrowed and one owned parameter
                // copied x for the owned use and then never released it.)
                for s in bor_slots.iter().chain(own_slots.iter()) {
                    if !after.contains(s) && !moved.contains(s) && self.droppable(*s) && !drops.contains(s) && inout != Some(*s) {
                        drops.push(*s);
                    }
                }
                if let Some(l) = inout {
                    lb.insert(l);
                }
                // Reuse: `a + b` where `a` dies here consumes `a`, so a unique string is extended in place.
                if let Op::Bin { op: crate::ast::BinOp::Add, a, b, .. } = &mut op {
                    if a.mode == Mode::Bor && a.slot != b.slot && drops.contains(&a.slot) {
                        a.mode = Mode::Move;
                        drops.retain(|d| *d != a.slot);
                    }
                }
                (op, drops, lb)
            }
        }
    }
}
