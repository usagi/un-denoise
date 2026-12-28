//! The product's own model file. It holds the graph of one known network, not arbitrary programs:
//! `Engine` accepts a file only when its SHA-256 matches the pinned value.
use std::io;

pub(crate) const MAGIC: &[u8; 8] = b"UNDPDF\0\x01";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    pub kind: String,
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    /// Name, single value, list.
    pub attrs: Vec<(String, i64, Vec<i64>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Values {
    Float(Vec<f32>),
    Index(Vec<i64>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Tensor {
    pub name: String,
    pub dims: Vec<usize>,
    pub values: Values,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub constants: Vec<Tensor>,
    pub shapes: Vec<(String, Vec<usize>)>,
    /// Running averages the state starts from.
    pub initial: Vec<f32>,
}

fn broken() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "damaged model file")
}

#[derive(Default)]
struct Writer(Vec<u8>);

impl Writer {
    fn count(&mut self, n: usize) {
        self.0.extend(
            u32::try_from(n)
                .expect("model sizes fit 32 bits")
                .to_le_bytes(),
        );
    }
    fn text(&mut self, s: &str) {
        self.count(s.len());
        self.0.extend(s.as_bytes());
    }
    fn texts(&mut self, list: &[String]) {
        self.count(list.len());
        list.iter().for_each(|s| self.text(s));
    }
    fn dims(&mut self, dims: &[usize]) {
        self.count(dims.len());
        dims.iter().for_each(|&d| self.count(d));
    }
    fn ints(&mut self, list: &[i64]) {
        self.count(list.len());
        list.iter().for_each(|v| self.0.extend(v.to_le_bytes()));
    }
    fn floats(&mut self, list: &[f32]) {
        self.count(list.len());
        list.iter().for_each(|v| self.0.extend(v.to_le_bytes()));
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n).ok_or_else(broken)?;
        self.0 = b;
        Ok(a)
    }
    /// A length. No list is longer than the bytes that are left, so a damaged count cannot reserve memory.
    fn count(&mut self) -> io::Result<usize> {
        let n = self.number()?;
        if n > self.0.len() {
            Err(broken())
        } else {
            Ok(n)
        }
    }
    fn number(&mut self) -> io::Result<usize> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().expect("four bytes")) as usize)
    }
    fn list<T>(&mut self, mut read: impl FnMut(&mut Self) -> io::Result<T>) -> io::Result<Vec<T>> {
        (0..self.count()?).map(|_| read(self)).collect()
    }
    fn text(&mut self) -> io::Result<String> {
        let n = self.count()?;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| broken())
    }
    fn dims(&mut self) -> io::Result<Vec<usize>> {
        self.list(Self::number)
    }
    fn ints(&mut self) -> io::Result<Vec<i64>> {
        self.list(|r| {
            Ok(i64::from_le_bytes(
                r.take(8)?.try_into().expect("eight bytes"),
            ))
        })
    }
    fn floats(&mut self) -> io::Result<Vec<f32>> {
        self.list(|r| {
            Ok(f32::from_le_bytes(
                r.take(4)?.try_into().expect("four bytes"),
            ))
        })
    }
}

impl Graph {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer(MAGIC.to_vec());
        w.count(self.nodes.len());
        for node in &self.nodes {
            w.text(&node.kind);
            w.texts(&node.inputs);
            w.texts(&node.outputs);
            w.count(node.attrs.len());
            for (name, value, list) in &node.attrs {
                w.text(name);
                w.0.extend(value.to_le_bytes());
                w.ints(list);
            }
        }
        w.count(self.constants.len());
        for t in &self.constants {
            w.text(&t.name);
            w.dims(&t.dims);
            match &t.values {
                Values::Float(v) => {
                    w.0.push(0);
                    w.floats(v);
                }
                Values::Index(v) => {
                    w.0.push(1);
                    w.ints(v);
                }
            }
        }
        w.count(self.shapes.len());
        for (name, dims) in &self.shapes {
            w.text(name);
            w.dims(dims);
        }
        w.floats(&self.initial);
        w.0
    }

    pub fn from_bytes(bytes: &[u8]) -> io::Result<Self> {
        let mut r = Reader(bytes.strip_prefix(MAGIC).ok_or_else(broken)?);
        let nodes = r.list(|r| {
            Ok(Node {
                kind: r.text()?,
                inputs: r.list(Reader::text)?,
                outputs: r.list(Reader::text)?,
                attrs: r.list(|r| {
                    let name = r.text()?;
                    let value = i64::from_le_bytes(r.take(8)?.try_into().expect("eight bytes"));
                    Ok((name, value, r.ints()?))
                })?,
            })
        })?;
        let constants = r.list(|r| {
            let (name, dims) = (r.text()?, r.dims()?);
            let values = match r.take(1)? {
                [0] => Values::Float(r.floats()?),
                [1] => Values::Index(r.ints()?),
                _ => return Err(broken()),
            };
            let len = match &values {
                Values::Float(v) => v.len(),
                Values::Index(v) => v.len(),
            };
            let expected = dims.iter().try_fold(1usize, |n, &d| n.checked_mul(d));
            if expected != Some(len) {
                Err(broken())
            } else {
                Ok(Tensor { name, dims, values })
            }
        })?;
        let shapes = r.list(|r| Ok((r.text()?, r.dims()?)))?;
        let initial = r.floats()?;
        if r.0.is_empty() {
            Ok(Self {
                nodes,
                constants,
                shapes,
                initial,
            })
        } else {
            Err(broken())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_survive_a_round_trip_and_damage_is_refused() {
        let graph = Graph {
            nodes: vec![Node {
                kind: "Conv".into(),
                inputs: vec!["x".into(), String::new()],
                outputs: vec!["y".into()],
                attrs: vec![("pads".into(), -3, vec![1, 2])],
            }],
            constants: vec![
                Tensor {
                    name: "w".into(),
                    dims: vec![2, 1],
                    values: Values::Float(vec![0.5, -1.]),
                },
                Tensor {
                    name: "axis".into(),
                    dims: vec![1],
                    values: Values::Index(vec![-1]),
                },
            ],
            shapes: vec![("y".into(), vec![1, 2])],
            initial: vec![-60., -90.],
        };
        let bytes = graph.to_bytes();
        assert_eq!(Graph::from_bytes(&bytes).unwrap(), graph);
        for end in 0..bytes.len() {
            assert!(Graph::from_bytes(&bytes[..end]).is_err(), "{end}");
        }
        assert!(Graph::from_bytes(&[&bytes[..], &[0]].concat()).is_err());
        let mut huge = bytes.clone();
        huge[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(Graph::from_bytes(&huge).is_err());
    }
}
