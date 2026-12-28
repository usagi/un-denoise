//! Minimal read-only protobuf fields consumed from the digest-pinned model.
//! The loader never interprets an arbitrary user-supplied graph.
use prost::Message;
#[derive(Message)]
pub struct Model {
    #[prost(message, required, tag = "7")]
    pub graph: Graph,
    #[prost(map = "string,string", tag = "14")]
    pub meta: std::collections::HashMap<String, String>,
}
#[derive(Message)]
pub struct Graph {
    #[prost(message, repeated, tag = "1")]
    pub nodes: Vec<Node>,
    #[prost(message, repeated, tag = "5")]
    pub initial: Vec<Tensor>,
    #[prost(message, repeated, tag = "11")]
    pub inputs: Vec<Value>,
    #[prost(message, repeated, tag = "12")]
    pub outputs: Vec<Value>,
    #[prost(message, repeated, tag = "13")]
    pub values: Vec<Value>,
}
#[derive(Message)]
pub struct Node {
    #[prost(string, repeated, tag = "1")]
    pub inputs: Vec<String>,
    #[prost(string, repeated, tag = "2")]
    pub outputs: Vec<String>,
    #[prost(string, tag = "4")]
    pub kind: String,
    #[prost(message, repeated, tag = "5")]
    pub attrs: Vec<Attr>,
}
#[derive(Message)]
pub struct Attr {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(int64, tag = "3")]
    pub integer: i64,
    #[prost(int64, repeated, tag = "8")]
    pub ints: Vec<i64>,
}
#[derive(Message)]
pub struct Tensor {
    #[prost(int64, repeated, tag = "1")]
    pub dims: Vec<i64>,
    #[prost(int32, tag = "2")]
    pub dtype: i32,
    #[prost(string, tag = "8")]
    pub name: String,
    #[prost(bytes, tag = "9")]
    pub data: Vec<u8>,
}
#[derive(Message)]
pub struct Value {
    #[prost(string, tag = "1")]
    pub name: String,
    #[prost(message, required, tag = "2")]
    pub ty: Type,
}
#[derive(Message)]
pub struct Type {
    #[prost(message, required, tag = "1")]
    pub tensor: TensorType,
}
#[derive(Message)]
pub struct TensorType {
    #[prost(message, required, tag = "2")]
    pub shape: Shape,
}
#[derive(Message)]
pub struct Shape {
    #[prost(message, repeated, tag = "1")]
    pub dims: Vec<Dim>,
}
#[derive(Message)]
pub struct Dim {
    #[prost(int64, tag = "1")]
    pub value: i64,
}
