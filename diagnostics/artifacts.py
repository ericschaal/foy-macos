"""On-disk formats shared by release checks and the optional test player."""
import struct


ASSEMBLY = "FoyDiagnostics"
DLL = ASSEMBLY + ".dll"

# A complete capture has four linear RGBA half-float planes per camera pose.
PHASES = ("air", "shallow", "deep", "seabed", "volume-off", "repeat", "up", "return")
PLANES = ("opaque", "filtered", "before", "after")
PIXEL = struct.Struct("<eeee")
