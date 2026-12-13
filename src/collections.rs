//! Maps and sets (roadmap #17) for the interpreter and the VM: insertion-ordered hash tables
//! with value semantics. Copies share the table (`Rc`) until one of them changes; a change to a
//! table nobody else holds happens in place. Iteration and printing follow insertion order, so
//! output is deterministic and identical in every engine (the native runtime does the same).

use crate::interp::Value;
use std::collections::HashMap;
use std::rc::Rc;

/// A key as a hashable value. Only types the checker accepts as keys (`Key`) reach here: Int,
/// Bool, Str, Unit, and lists / constructors made of keys.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum K {
    Int(i64),
    Bool(bool),
    Str(Rc<str>),
    Unit,
    List(Vec<K>),
    Ctor(Rc<str>, Vec<K>),
}

pub fn key(v: &Value) -> Option<K> {
    Some(match v {
        Value::Int(i) => K::Int(*i),
        Value::Bool(b) => K::Bool(*b),
        Value::Str(s) => K::Str(s.clone()),
        Value::Unit => K::Unit,
        Value::List(xs) => K::List(xs.iter().map(key).collect::<Option<_>>()?),
        Value::Ctor(c, fs) => K::Ctor(c.clone(), fs.iter().map(key).collect::<Option<_>>()?),
        Value::CtorFn(c, 0) => K::Ctor(c.clone(), vec![]),
        _ => return None,
    })
}

#[derive(Clone, Default)]
pub struct Table {
    /// entries in insertion order; removed ones leave `None` until the next compaction
    entries: Vec<Option<(Value, Value)>>,
    index: HashMap<K, usize>,
}

impl Table {
    pub fn len(&self) -> usize {
        self.index.len()
    }
    pub fn get(&self, k: &Value) -> Option<&Value> {
        let i = *self.index.get(&key(k)?)?;
        self.entries[i].as_ref().map(|(_, v)| v)
    }
    pub fn get_mut(&mut self, k: &Value) -> Option<&mut Value> {
        let i = *self.index.get(&key(k)?)?;
        self.entries[i].as_mut().map(|(_, v)| v)
    }
    pub fn contains(&self, k: &Value) -> bool {
        key(k).map_or(false, |k| self.index.contains_key(&k))
    }
    /// Insert or replace; a replaced key keeps its original position (as in Python).
    pub fn insert(&mut self, k: Value, v: Value) {
        let kk = key(&k).expect("checked key type");
        match self.index.get(&kk) {
            Some(&i) => self.entries[i] = Some((k, v)),
            None => {
                self.index.insert(kk, self.entries.len());
                self.entries.push(Some((k, v)));
            }
        }
    }
    pub fn remove(&mut self, k: &Value) {
        let Some(kk) = key(k) else { return };
        if let Some(i) = self.index.remove(&kk) {
            self.entries[i] = None;
            if self.entries.len() > 16 && self.index.len() * 2 < self.entries.len() {
                self.compact();
            }
        }
    }
    fn compact(&mut self) {
        let live: Vec<(Value, Value)> = self.entries.drain(..).flatten().collect();
        self.index.clear();
        for (k, v) in live {
            self.insert(k, v);
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = &(Value, Value)> {
        self.entries.iter().flatten()
    }
    pub fn keys(&self) -> Vec<Value> {
        self.iter().map(|(k, _)| k.clone()).collect()
    }
    pub fn values(&self) -> Vec<Value> {
        self.iter().map(|(_, v)| v.clone()).collect()
    }
    /// Same keys mapped to equal values, in any order.
    pub fn same(&self, other: &Table, eq: &dyn Fn(&Value, &Value) -> bool) -> bool {
        self.len() == other.len() && self.iter().all(|(k, v)| other.get(k).map_or(false, |w| eq(v, w)))
    }
}

pub fn map_from(pairs: Vec<(Value, Value)>) -> Value {
    let mut t = Table::default();
    for (k, v) in pairs {
        t.insert(k, v);
    }
    Value::Map(Rc::new(t))
}

pub fn set_from(xs: impl IntoIterator<Item = Value>) -> Value {
    let mut t = Table::default();
    for x in xs {
        t.insert(x, Value::Unit);
    }
    Value::Set(Rc::new(t))
}
