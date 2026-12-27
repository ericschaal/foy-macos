//! Keep DXBC resource dimensions and access rules typed until Metal declarations.
use super::*;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum View {
    Resource(u32),
    Uav(u32),
    Shared(u32),
}

impl std::fmt::Display for View {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Resource(slot) => write!(out, "t{slot}"),
            Self::Uav(slot) => write!(out, "u{slot}"),
            Self::Shared(slot) => write!(out, "g{slot}"),
        }
    }
}

impl View {
    pub(super) fn read_only(self) -> bool {
        matches!(self, Self::Resource(_))
    }
}

// Values are the resource dimension tokens in extended DXBC instructions.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Dimension {
    Buffer = 1,
    D2 = 3,
    D2Ms = 4,
    D3 = 5,
    Cube = 6,
    D2Array = 8,
    D2MsArray = 9,
    CubeArray = 10,
}

impl Dimension {
    pub(super) fn cube(self) -> bool {
        matches!(self, Self::Cube | Self::CubeArray)
    }

    pub(super) fn multisampled(self) -> bool {
        matches!(self, Self::D2Ms | Self::D2MsArray)
    }

    pub(super) fn planar(self) -> bool {
        matches!(self, Self::D2 | Self::D2Array)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Texture {
    pub kind: Dimension,
    pub ty: Type,
    pub format: ReturnType,
    pub access: Option<Access>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Access {
    Read,
    ReadWrite,
    Sample,
    Compare,
}

impl Texture {
    pub(super) fn new(dimension: &str, types: &[ReturnType; 4]) -> Result<Self> {
        let kind = match dimension {
            "buffer" => Dimension::Buffer,
            "texture2d" => Dimension::D2,
            "texture2dms" => Dimension::D2Ms,
            "texture3d" => Dimension::D3,
            "texturecube" => Dimension::Cube,
            "texture2darray" => Dimension::D2Array,
            "texture2dmsarray" => Dimension::D2MsArray,
            "texturecubearray" => Dimension::CubeArray,
            _ => bail!("unsupported texture dimension {dimension}"),
        };
        ensure!(
            types.iter().all(|&t| t == types[0]),
            "mixed texture return types"
        );
        let ty = match types[0] {
            ReturnType::Float | ReturnType::Unorm | ReturnType::Snorm => Float,
            ReturnType::Uint => Uint,
            ReturnType::Sint => Type::Int,
            _ => bail!("unsupported texture type"),
        };
        Ok(Self {
            kind,
            ty,
            format: types[0],
            access: None,
        })
    }

    pub(super) fn use_as(&mut self, access: Access) -> Result<Self> {
        ensure!(
            !self.kind.multisampled() || access == Access::Read,
            "invalid MSAA access"
        );
        self.access = Some(match (self.access, access) {
            (None, mode) => mode,
            (Some(old), mode) if old == mode => mode,
            (Some(Access::Read), Access::Sample) | (Some(Access::Sample), Access::Read) => {
                Access::Sample
            }
            (Some(Access::Read | Access::Sample), Access::Compare)
            | (Some(Access::Compare), Access::Read | Access::Sample) => Access::Compare,
            _ => bail!("incompatible texture access modes"),
        });
        Ok(*self)
    }

    pub(super) fn declaration(self, writable: bool) -> Result<(&'static str, &'static str)> {
        use Dimension::*;
        let kind = match (self.kind, self.access) {
            (D2, Some(Access::Compare)) => "depth2d",
            (D2Array, Some(Access::Compare)) => "depth2d_array",
            (Cube, Some(Access::Compare)) => "depthcube",
            (CubeArray, Some(Access::Compare)) => "depthcube_array",
            (_, Some(Access::Compare)) => bail!("invalid comparison texture"),
            (Buffer, _) => "texture_buffer",
            (D2, _) => "texture2d",
            (D2Ms, _) => "texture2d_ms",
            (D3, _) => "texture3d",
            (Cube, _) => "texturecube",
            (D2Array, _) => "texture2d_array",
            (D2MsArray, _) => "texture2d_ms_array",
            (CubeArray, _) => "texturecube_array",
        };
        let access = match self.access {
            Some(Access::ReadWrite) => "read_write",
            Some(Access::Sample | Access::Compare) => "sample",
            None if writable => "write",
            None if self.kind.cube() => "sample",
            _ => "read",
        };
        Ok((kind, access))
    }
}

#[derive(Clone, Copy)]
pub(super) enum Storage {
    Device(u32),
    /// The caller supplies a valid structured view without a byte-length table.
    External {
        max_records: u32,
    },
    Threadgroup(u32),
}

// Only a real view length can be returned by bufinfo. An address limit
// prevents index overflow but says nothing about the bound allocation.
#[derive(Clone, Copy)]
pub(super) enum ViewLength {
    Device { slot: u32, stride: u32 },
    Threadgroup { bytes: u32, stride: u32 },
    Texture { view: View, nullable: bool },
}

pub(super) enum AccessLimit {
    Length(ViewLength),
    MaxRecords(u32),
}

impl std::fmt::Display for AccessLimit {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Length(length) => length.fmt(out),
            Self::MaxRecords(n) => write!(out, "{n}u"),
        }
    }
}

impl std::fmt::Display for ViewLength {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let stride = match self {
            Self::Texture { view, nullable } => {
                if *nullable {
                    write!(out, "is_null_texture({view}) ? 0u : ")?;
                }
                return write!(out, "{view}.get_width()");
            }
            Self::Device { slot, stride } => {
                write!(out, "sizes[{slot}]")?;
                *stride
            }
            Self::Threadgroup { bytes, stride } => {
                write!(out, "{bytes}u")?;
                *stride
            }
        };
        if stride != 0 {
            write!(out, " / {stride}u")?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) struct Buffer {
    pub storage: Storage,
    pub stride: u32,
    pub atomic: bool,
}
impl Buffer {
    pub(super) fn record_type(self) -> String {
        format!("array<uint, {}>", self.stride / 4)
    }

    /// Raw views are indexed in bytes, structured views in records.
    pub(super) fn access_limit(self) -> AccessLimit {
        let stride = self.stride;
        match self.storage {
            Storage::Device(slot) => AccessLimit::Length(ViewLength::Device { slot, stride }),
            Storage::Threadgroup(bytes) => {
                AccessLimit::Length(ViewLength::Threadgroup { bytes, stride })
            }
            Storage::External { max_records } => AccessLimit::MaxRecords(max_records),
        }
    }

    pub(super) fn read(self, addr: String) -> String {
        if self.atomic {
            format!("atomic_load_explicit(&{addr}, memory_order_relaxed)")
        } else {
            addr
        }
    }

    pub(super) fn write(self, addr: &str, value: &str) -> String {
        if self.atomic {
            format!("atomic_store_explicit(&{addr}, {value}, memory_order_relaxed);")
        } else {
            format!("{addr} = {value};")
        }
    }

    pub(super) fn word_offset(self, offset: &Operand) -> Result<u32> {
        plain(offset)?;
        let [bytes] = offset.immediate_values.as_slice() else {
            bail!("dynamic structured offset")
        };
        ensure!(
            offset.reg_type == Reg::Immediate32 && bytes % 4 == 0 && *bytes < self.stride,
            "invalid structured offset"
        );
        Ok(bytes / 4)
    }
}
