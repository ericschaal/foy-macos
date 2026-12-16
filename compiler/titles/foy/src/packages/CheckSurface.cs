using System.Runtime.InteropServices;

// The Windows mscorlib refers to kernel32 in its Console initializer.
// Return the API listing via libc without loading either Steam library.
static class CheckSurface
{
    [DllImport("__Internal", EntryPoint = "puts")]
    private static extern int Print(string message);

    static int Main(string[] args)
    {
        if (args[0] == "mac")
        {
            int result = CheckLayout.Run();
            if (result != 0) return result;
        }
        else if (args[0] != "windows") return 14;
        return Print(CheckLayout.Surface()) < 0 ? 13 : 0;
    }
}
