//! A conservative receiver analysis for Unity startup callbacks. A read is
//! actionable only when it traces to a field of this instance or to a known
//! mesh provider on the same GameObject.
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::Path,
};

use anyhow::{Context, Result};
use dotnetdll::prelude::{
    BaseType, FieldSource, Instruction, MethodIndex, MethodReferenceParent, MethodSource,
    MethodType, ReadOptions, Resolution, TypeIndex, TypeSource, UserMethod, UserType,
};
use memchr::memmem;

use super::Script;

pub(super) fn provider(name: &str) -> bool {
    matches!(name, "SkinnedMeshRenderer" | "MeshFilter" | "MeshCollider")
}

fn cpu_read(api: &str) -> bool {
    matches!(
        api,
        "get_vertices"
            | "get_normals"
            | "get_tangents"
            | "get_colors"
            | "get_colors32"
            | "get_triangles"
            | "get_boneWeights"
            | "get_bindposes"
            | "get_uv"
            | "get_uv2"
            | "get_uv3"
            | "get_uv4"
            | "get_uv5"
            | "get_uv6"
            | "get_uv7"
            | "get_uv8"
            | "GetVertices"
            | "GetNormals"
            | "GetTangents"
            | "GetColors"
            | "GetUVs"
            | "GetIndices"
            | "GetTriangles"
            | "GetBindposes"
            | "GetAllBoneWeights"
            | "GetBonesPerVertex"
            | "GetBlendShapeFrameVertices"
            | "GetVertexBufferData"
            | "GetIndexBufferData"
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Origin {
    pub field: Option<String>,
    pub provider: Option<String>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
enum Value {
    #[default]
    Unknown,
    This,
    Sibling,
    Mesh(Origin),
}

#[derive(Default, Debug)]
pub(super) struct Plan {
    pub reads: BTreeMap<Origin, String>,
    pub review: BTreeSet<&'static str>,
}

#[derive(Debug)]
enum Op {
    This,
    Field(String),
    ForeignField,
    Load(u16),
    Store(u16),
    Dup,
    Unknown,
    Clear,
    LocalCall {
        target: usize,
        argc: usize,
    },
    Unity {
        owner: String,
        api: String,
        argc: usize,
    },
}

struct Method {
    name: String,
    ops: Vec<Op>,
}

fn translate(
    dll: &Resolution<'_>,
    class: TypeIndex,
    indices: &HashMap<MethodIndex, usize>,
    op: &Instruction,
) -> Option<Op> {
    use Instruction as I;
    Some(match op {
        I::LoadArgument(0) => Op::This,
        I::LoadField {
            param0: FieldSource::Definition(index),
            ..
        } if index.parent_type() == class => Op::Field(dll[*index].name.to_string()),
        I::LoadField { .. } => Op::ForeignField,
        I::LoadLocal(slot) => Op::Load(*slot),
        I::StoreLocal(slot) => Op::Store(*slot),
        I::Duplicate => Op::Dup,
        I::Call { param0, .. } | I::CallVirtual { param0, .. } => {
            let target = match param0 {
                MethodSource::User(method) => *method,
                MethodSource::Generic(inst) => inst.base,
            };
            match target {
                UserMethod::Definition(index) => {
                    let Some(&target) = indices.get(&index) else {
                        return Some(Op::Clear);
                    };
                    Op::LocalCall {
                        target,
                        argc: dll[index].signature.parameters.len(),
                    }
                }
                UserMethod::Reference(index) => {
                    let call = &dll[index];
                    let MethodReferenceParent::Type(MethodType::Base(ty)) = &call.parent else {
                        return Some(Op::Clear);
                    };
                    let BaseType::Type {
                        source: TypeSource::User(UserType::Reference(owner)),
                        ..
                    } = ty.as_ref()
                    else {
                        return Some(Op::Clear);
                    };
                    let owner = &dll[*owner];
                    if owner.namespace.as_deref() != Some("UnityEngine") {
                        return Some(Op::Clear);
                    }
                    Op::Unity {
                        owner: owner.name.to_string(),
                        api: call.name.to_string(),
                        argc: call.signature.parameters.len(),
                    }
                }
            }
        }
        I::LoadArgument(_)
        | I::LoadConstantInt32(_)
        | I::LoadConstantInt64(_)
        | I::LoadConstantFloat32(_)
        | I::LoadConstantFloat64(_)
        | I::LoadNull => Op::Unknown,
        I::NoOperation => return None,
        _ => Op::Clear,
    })
}

#[derive(Default)]
struct Startup {
    visited: HashSet<usize>,
    bindings: BTreeMap<String, Value>,
}

fn receiver(stack: &[Value], argc: usize) -> Value {
    stack.iter().rev().nth(argc).cloned().unwrap_or_default()
}

impl Startup {
    /// Treat a getter as a reference to the sibling's serialized mesh only
    /// until a setter supplies a different origin. Ambiguous writes lose it.
    fn binding(&mut self, provider: &str, api: &str, argument: Option<Value>) -> Value {
        if matches!(api, "set_mesh" | "set_sharedMesh") {
            let src = argument.unwrap_or_default();
            let entry = self
                .bindings
                .entry(provider.to_owned())
                .or_insert_with(|| src.clone());
            if *entry != src {
                *entry = Value::Unknown;
            }
        } else if matches!(api, "get_mesh" | "get_sharedMesh") {
            let field = match self.bindings.get(provider) {
                Some(Value::Mesh(origin)) => origin.field.clone(),
                Some(_) => return Value::Unknown,
                None => None,
            };
            return Value::Mesh(Origin {
                field,
                provider: Some(provider.to_owned()),
            });
        }
        Value::Unknown
    }

    fn visit(&mut self, index: usize, methods: &[Method], script: &str, plan: &mut Plan) {
        if !self.visited.insert(index) {
            return;
        }
        let method = &methods[index];
        let mut stack = Vec::<Value>::new();
        let mut locals = HashMap::<u16, Value>::new();
        let mut guarded = false;
        for op in &method.ops {
            match op {
                Op::This => stack.push(Value::This),
                Op::ForeignField => {
                    // ldfld replaces just the object on top. A receiver below
                    // an argument like options.submesh is still identifiable.
                    stack.pop();
                    stack.push(Value::Unknown);
                }
                Op::Field(name) => {
                    let value = if stack.pop() == Some(Value::This) {
                        Value::Mesh(Origin {
                            field: Some(name.clone()),
                            provider: None,
                        })
                    } else {
                        Value::Unknown
                    };
                    stack.push(value);
                }
                Op::Load(slot) => stack.push(locals.get(slot).cloned().unwrap_or_default()),
                Op::Store(slot) => {
                    locals.insert(*slot, stack.pop().unwrap_or_default());
                }
                Op::Dup => stack.push(stack.last().cloned().unwrap_or_default()),
                Op::Unknown => stack.push(Value::Unknown),
                Op::Clear => stack.clear(),
                Op::LocalCall { target, argc } => {
                    if receiver(&stack, *argc) == Value::This {
                        self.visit(*target, methods, script, plan);
                    }
                    stack.clear();
                }
                Op::Unity { owner, api, argc } => {
                    let recv = receiver(&stack, *argc);
                    let mut result = Value::Unknown;
                    match (owner.as_str(), api.as_str()) {
                        ("Component", "get_gameObject") if recv == Value::This => {
                            result = Value::This
                        }
                        ("Component" | "GameObject", "GetComponent") if recv == Value::This => {
                            result = Value::Sibling
                        }
                        (owner, api) if provider(owner) && recv == Value::Sibling => {
                            result = self.binding(owner, api, stack.last().cloned());
                        }
                        ("Object", "Instantiate") if *argc == 1 => {
                            result = stack.last().cloned().unwrap_or_default();
                        }
                        ("Mesh", "get_isReadable") => guarded = true,
                        ("Mesh", "CombineMeshes") => {
                            plan.review.insert("runtime CombineInstance array");
                        }
                        ("Mesh", api) if cpu_read(api) => {
                            if guarded {
                                plan.review.insert("readability guard");
                            } else if let Value::Mesh(origin) = recv {
                                let key = origin.field.as_ref().or(origin.provider.as_ref());
                                if let Some(key) = key {
                                    let reason =
                                        format!("{script}.{key} via {} -> Mesh.{api}", method.name);
                                    plan.reads.entry(origin).or_insert(reason);
                                }
                            } else {
                                plan.review.insert("runtime or computed mesh");
                            }
                        }
                        _ => {}
                    }
                    stack.clear();
                    stack.push(result);
                }
            }
        }
    }
}

fn analyze(script: &str, methods: &[Method]) -> Plan {
    let mut plan = Plan::default();
    let mut visited = HashSet::new();
    for (index, method) in methods.iter().enumerate() {
        if matches!(method.name.as_str(), "Awake" | "OnEnable" | "Start") {
            let mut root = Startup::default();
            root.visit(index, methods, script, &mut plan);
            visited.extend(root.visited);
        }
    }
    for (index, method) in methods.iter().enumerate() {
        if !visited.contains(&index) && method.ops.iter().any(|op| {
            matches!(op, Op::Unity {owner, api, ..} if owner == "Mesh" && (cpu_read(api) || api == "CombineMeshes"))
        }) {
            plan.review.insert("outside startup calls");
            break;
        }
    }
    plan
}

pub(super) fn plans(
    data: &Path,
    scripts: &BTreeMap<i64, Script>,
) -> Result<BTreeMap<Script, Plan>> {
    let mut assemblies = BTreeMap::<&str, BTreeSet<&str>>::new();
    for script in scripts.values() {
        assemblies
            .entry(&script.assembly)
            .or_default()
            .insert(&script.name);
    }
    let mut plans = BTreeMap::new();
    for (assembly, names) in assemblies {
        let path = data.join("Managed").join(assembly);
        if !path.try_exists()? {
            continue;
        }
        anyhow::ensure!(
            path.canonicalize()? == path && path.is_file(),
            "invalid assembly {assembly}"
        );
        let bytes = fs::read(&path)?;
        if memmem::find(&bytes, b"Mesh\0").is_none() {
            continue;
        }
        let dll = Resolution::parse(&bytes, ReadOptions::default().with_lazy_attributes(true))
            .with_context(|| format!("reading {assembly}"))?;
        for (index, class) in dll.enumerate_type_definitions() {
            let name = class.type_name();
            if !names.contains(name.as_str()) {
                continue;
            }
            let bodies: Vec<_> = dll
                .enumerate_methods(index)
                .filter(|(_, method)| method.signature.instance)
                .filter_map(|(id, method)| {
                    Some((id, &method.name, &method.body.as_ref()?.instructions))
                })
                .collect();
            let indices = bodies
                .iter()
                .enumerate()
                .map(|(i, (id, _, _))| (*id, i))
                .collect();
            let methods: Vec<_> = bodies
                .into_iter()
                .map(|(_, method, instructions)| Method {
                    name: method.to_string(),
                    ops: instructions
                        .iter()
                        .filter_map(|op| translate(&dll, index, &indices, op))
                        .collect(),
                })
                .collect();
            let plan = analyze(&name, &methods);
            if !plan.reads.is_empty() || !plan.review.is_empty() {
                plans.insert(
                    Script {
                        assembly: assembly.to_owned(),
                        name,
                    },
                    plan,
                );
            }
        }
    }
    Ok(plans)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mesh(api: &str) -> Op {
        Op::Unity {
            owner: "Mesh".into(),
            api: api.into(),
            argc: 0,
        }
    }
    fn method(name: &str, ops: Vec<Op>) -> Method {
        Method {
            name: name.into(),
            ops,
        }
    }

    #[test]
    fn follows_direct_startup_calls_and_local_aliases_only() {
        use Op::*;
        let plan = analyze(
            "Script",
            &[
                method("Awake", vec![This, LocalCall { target: 1, argc: 0 }]),
                method(
                    "Read",
                    vec![
                        This,
                        Field("source".into()),
                        Store(0),
                        Load(0),
                        mesh("get_vertices"),
                    ],
                ),
                method(
                    "Event",
                    vec![This, Field("other".into()), mesh("GetTriangles")],
                ),
            ],
        );
        assert_eq!(plan.reads.len(), 1);
        assert!(
            plan.reads
                .values()
                .any(|reason| reason == "Script.source via Read -> Mesh.get_vertices")
        );
        assert!(plan.review.contains("outside startup calls"));
    }

    #[test]
    fn a_field_argument_does_not_consume_or_become_the_mesh_receiver() {
        use Op::*;
        let call = Op::Unity {
            owner: "Mesh".into(),
            api: "GetTriangles".into(),
            argc: 1,
        };
        let stage = method(
            "Start",
            vec![This, Field("shape".into()), Unknown, ForeignField, call],
        );
        let plan = analyze("Component", &[stage]);
        assert_eq!(plan.reads.len(), 1);
        assert!(
            plan.reads
                .values()
                .any(|why| why.ends_with("Mesh.GetTriangles"))
        );
        assert!(plan.review.is_empty());

        let stage = method("Start", vec![This, ForeignField, mesh("get_vertices")]);
        let plan = analyze("Component", &[stage]);
        assert!(plan.reads.is_empty());
        assert!(plan.review.contains("runtime or computed mesh"));
    }

    #[test]
    fn guards_and_conflicting_assignments_preserve_uncertainty() {
        use Op::*;
        let plan = analyze(
            "Script",
            &[method(
                "Start",
                vec![
                    This,
                    Field("source".into()),
                    mesh("get_isReadable"),
                    This,
                    Field("source".into()),
                    mesh("GetVertices"),
                ],
            )],
        );
        assert!(plan.reads.is_empty());
        assert!(plan.review.contains("readability guard"));
        let mut root = Startup::default();
        for field in ["a", "b"] {
            root.binding(
                "MeshFilter",
                "set_mesh",
                Some(Value::Mesh(Origin {
                    field: Some(field.into()),
                    provider: None,
                })),
            );
        }
        assert_eq!(
            root.binding("MeshFilter", "get_sharedMesh", None),
            Value::Unknown
        );
    }
}
