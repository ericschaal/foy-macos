// Standalone recorder test, with no references to Unity or the game.
using System;
using System.Runtime.CompilerServices;

public static class ManagedHangFixture
{
    [MethodImpl(MethodImplOptions.NoInlining)]
    public static int BusyLoop()
    {
        int started = Environment.TickCount;
        int value = 1;
        while (unchecked((uint)(Environment.TickCount - started)) < 13000u)
        {
            for (int i = 0; i < 250000; ++i)
                value = unchecked(value * 1664525 + 1013904223);
        }
        return value;
    }
}
