// Offline check for the Steamworks.NET callback ABI in the Unity ARM64 Mono VM.
// Does not initialize the Steam API or load the game's managed scripts.
using System;
using System.Collections.Generic;
using System.Reflection;
using System.Runtime.InteropServices;
using Steamworks;

public static class CheckLayout
{
    public static string Surface()
    {
        Assembly a = typeof(SteamAPI).Assembly;
        var records = new List<string> { "assembly " + a.FullName };
        var flags = BindingFlags.Public | BindingFlags.Instance | BindingFlags.Static | BindingFlags.DeclaredOnly;
        foreach (Type t in a.GetExportedTypes())
        {
            records.Add("type " + t.FullName);
            foreach (MemberInfo member in t.GetMembers(flags))
                records.Add("member " + t.FullName + " " + member.MemberType + " " + member.ToString());
        }
        foreach (MethodInfo method in a.GetType("Steamworks.NativeMethods", true).GetMethods(flags | BindingFlags.NonPublic))
        {
            var import = (DllImportAttribute)Attribute.GetCustomAttribute(method, typeof(DllImportAttribute));
            if (import != null)
                records.Add("import " + import.Value + " " + import.EntryPoint + " " + method.ToString());
        }
        records.Sort(StringComparer.Ordinal);
        return string.Join("\n", records);
    }

    public static int Run()
    {
        if (IntPtr.Size != 8 || !Packsize.Test()) return 1;
        if (Marshal.SizeOf(typeof(CallbackMsg_t)) != 20) return 2;
        if (Marshal.OffsetOf(typeof(CallbackMsg_t), "m_pubParam").ToInt32() != 8) return 3;
        if (Marshal.OffsetOf(typeof(CallbackMsg_t), "m_cubParam").ToInt32() != 16) return 4;
        if (Marshal.SizeOf(typeof(UserStatsReceived_t)) != 20) return 5;
        if (Marshal.OffsetOf(typeof(UserStatsReceived_t), "m_steamIDUser").ToInt32() != 12) return 6;
        if (Marshal.SizeOf(typeof(UserStatsStored_t)) != 12) return 7;
        if (Marshal.SizeOf(typeof(UserAchievementStored_t)) != 148) return 8;
        if (Marshal.OffsetOf(typeof(UserAchievementStored_t), "m_nCurProgress").ToInt32() != 140) return 9;
        if (Marshal.SizeOf(typeof(RemoteStorageEnumerateUserSubscribedFilesResult_t)) != 612) return 10;
        const string name = "UnityPortSteamInitializationFailed";
        var binding = typeof(SteamAPI).GetMethod(name, BindingFlags.NonPublic | BindingFlags.Static);
        if (binding == null || !binding.IsPrivate || binding.GetParameters().Length != 0 ||
            binding.ReturnType != typeof(void)) return 11;
        var import = (DllImportAttribute)Attribute.GetCustomAttribute(binding, typeof(DllImportAttribute));
        if (import == null || import.Value != "__Internal" || import.EntryPoint != name) return 12;
        return 0;
    }
}
