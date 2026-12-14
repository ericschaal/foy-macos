"""Build a typed MonoBehaviour schema using the player's own managed assemblies."""
from pathlib import Path

from UnityPy.helpers.Tpk import get_typetree_node
from UnityPy.helpers.TypeTreeGenerator import TypeTreeGenerator
from UnityPy.helpers.TypeTreeNode import TypeTreeNode


def generator_for(data, unity_version):
    generator = TypeTreeGenerator(unity_version)
    generator.load_local_dll_folder(str(Path(data) / "Managed"))
    return generator


def managed_node(obj, generator, assembly, fullname):
    """Keep Unity's native prefix and use the managed schema for the script fields.

    TypeTreeGeneratorAPI may put alignment on m_Script instead of m_Enabled.
    That reads a shifted script pointer even when reserialization matches.
    Neither the UnityPy nor the generator's shared node cache should be mutated.
    """
    if obj.type.name != "MonoBehaviour":
        raise ValueError(f"{fullname} must be a MonoBehaviour record")
    native = get_typetree_node(obj.class_id, obj.version)
    generated = generator.get_nodes_up(assembly, fullname)
    prefix = native.m_Children
    fields = generated.m_Children
    if [n.m_Name for n in fields[:len(prefix)]] != [n.m_Name for n in prefix]:
        raise ValueError(f"Unexpected MonoBehaviour header in {fullname}")
    return TypeTreeNode(generated.m_Level, generated.m_Type, generated.m_Name,
                        generated.m_ByteSize, generated.m_Version,
                        [*prefix, *fields[len(prefix):]], m_MetaFlag=generated.m_MetaFlag)
