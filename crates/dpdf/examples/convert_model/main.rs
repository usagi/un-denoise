//! Turn the pinned ONNX original into the product's own file: convert_model INPUT.onnx OUTPUT.unmodel
mod proto;

use prost::Message;
use proto::Model;
use sha2::{Digest, Sha256};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};
use undenoise_dpdf::{Graph, MODEL_SHA256, Node, Tensor, Values};

const BYTES: u64 = 10_493_337;
const SHA: &str = "7f0575a5cec0ba4ffd8f8bd657e06d007e4ccdd955d76faab922b9d3291dc14b";

fn main() -> io::Result<()> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [input, output] = &args[..] else {
        return Err(error("convert_model INPUT.onnx OUTPUT.unmodel"));
    };
    let bytes = graph(&checked_model(input.as_ref())?)?.to_bytes();
    if format!("{:x}", Sha256::digest(&bytes)) != MODEL_SHA256 {
        return Err(error("the result is not the file the engine accepts"));
    }
    File::create_new(output)?.write_all(&bytes)?;
    println!("{MODEL_SHA256}");
    Ok(())
}

fn error(e: impl std::fmt::Display) -> io::Error {
    io::Error::other(e.to_string())
}

fn checked_model(path: &Path) -> io::Result<Vec<u8>> {
    let mut model = Vec::new();
    File::open(path)?.take(BYTES + 1).read_to_end(&mut model)?;
    if model.len() as u64 != BYTES || format!("{:x}", Sha256::digest(&model)) != SHA {
        return Err(error("not the pinned DPDFNet2 original"));
    }
    Ok(model)
}

fn parse_init(text: Option<String>, dst: &mut [f32]) -> io::Result<()> {
    let raw = text.ok_or_else(|| error("missing initialization metadata"))?;
    let mut values = raw.split(',');
    for out in dst {
        *out = values
            .next()
            .and_then(|x| x.parse::<f32>().ok())
            .filter(|x| x.is_finite())
            .ok_or_else(|| error("invalid state initializer"))?;
    }
    if values.next().is_some() {
        return Err(error("unexpected state size"));
    }
    Ok(())
}

/// The same graph in the form the product engine reads.
fn graph(bytes: &[u8]) -> io::Result<Graph> {
    let Model { graph: g, mut meta } = Model::decode(bytes).map_err(error)?;
    let mut initial = vec![0.; 577];
    parse_init(meta.remove("erb_norm_init"), &mut initial[..481])?;
    parse_init(meta.remove("spec_norm_init"), &mut initial[481..])?;
    let sizes = |dims: Vec<i64>| dims.into_iter().map(|d| d as usize).collect::<Vec<_>>();
    let mut constants = Vec::new();
    for t in g.initial {
        let values = match t.dtype {
            1 => Values::Float(
                t.data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect(),
            ),
            7 => Values::Index(
                t.data
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|b| i64::from_le_bytes(*b))
                    .collect(),
            ),
            _ => return Err(error("unknown constant type")),
        };
        constants.push(Tensor {
            name: t.name,
            dims: sizes(t.dims),
            values,
        });
    }
    let nodes = g.nodes.into_iter().map(|n| Node {
        kind: n.kind,
        inputs: n.inputs,
        outputs: n.outputs,
        attrs: n
            .attrs
            .into_iter()
            .map(|a| (a.name, a.integer, a.ints))
            .collect(),
    });
    let shapes = g.values.into_iter().chain(g.outputs).chain(g.inputs);
    let shapes = shapes.map(|v| {
        (
            v.name,
            sizes(
                v.ty.tensor
                    .shape
                    .dims
                    .into_iter()
                    .map(|d| d.value)
                    .collect(),
            ),
        )
    });
    Ok(Graph {
        nodes: nodes.collect(),
        constants,
        shapes: shapes.collect(),
        initial,
    })
}
