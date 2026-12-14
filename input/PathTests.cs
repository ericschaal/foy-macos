// Standalone .NET process with synthetic descriptors. It never initializes
// Unity's native input manager, enumerates hardware, or submits input.
using System;
using System.Collections.Generic;
using System.Reflection;
using UnityEngine.InputSystem;
using UnityEngine.InputSystem.Controls;
using UnityEngine.InputSystem.DualShock;
using UnityEngine.InputSystem.Layouts;
using UnityEngine.InputSystem.Utilities;
using UnityEngine.InputSystem.XInput;

static class PathTests
{
    static int checks;

    static void Require(bool value)
    {
        if (!value) throw new InvalidOperationException($"Controller fixture check {checks + 1} failed");
        ++checks;
    }

    static void Match(string pattern, string positive, string negative)
    {
        var matcher = new InputDeviceMatcher().WithInterface("HID").WithProduct(pattern);
        bool Accepts(string api, string product) => matcher.MatchPercentage(
            new InputDeviceDescription { interfaceName = api, product = product }) > 0;
        Require(Accepts("HID", positive));
        Require(!Accepts("HID", negative));
        Require(!Accepts("HID", "Wireless Controller"));
        Require(!Accepts("XInput", positive));
    }

    static void Paths<T>(string layout, string expected) where T : Gamepad, new()
    {
        var state = typeof(T).GetCustomAttribute<InputControlLayoutAttribute>().stateType;
        var names = new HashSet<string>();
        foreach (var field in state.GetFields())
            foreach (var control in field.GetCustomAttributes<InputControlAttribute>())
                if (!control.noisy && !control.synthetic) names.Add(control.name);

        // Model the device-name rule in InputDeviceBuilder. Use Unity's own
        // public control builders and path getters on the compiled Mac types.
        var pad = new T();
        var name = layout.Substring(layout.LastIndexOf(':') + 1);
        pad.Setup(1, 0, 0).WithLayout(new InternedString(layout)).WithName(name);
        Require(pad.layout == layout && pad.path == "/" + expected);
        foreach (var button in new[] { "buttonSouth", "buttonEast", "buttonWest", "buttonNorth", "start" })
        {
            Require(names.Contains(button));
            var control = new ButtonControl();
            control.Setup().WithParent(pad).WithName(button);
            Require(control.path == "/" + expected + "/" + button);
        }
        foreach (var axis in new[] { "leftStick/x", "leftStick/y", "rightStick/x", "rightStick/y",
                                     "leftTrigger", "rightTrigger" })
        {
            Require(names.Contains(axis));
            Require(InputControlPath.Combine(pad, axis) == "/" + expected + "/" + axis);
        }
    }

    static void Main(string[] layouts)
    {
        const string wired = "Xbox 360 Wired Controller", wireless = "Xbox Wireless Controller";
        Match("Xbox.*Wired Controller", wired, wireless);
        Match("Xbox.*Wireless Controller", wireless, wired);
        Paths<XboxGamepadMacOS>(layouts[0], "XInputControllerWindows");
        Paths<XboxOneGampadMacOSWireless>(layouts[1], "XInputControllerWindows");
        Paths<DualShock4GamepadHID>(nameof(DualShock4GamepadHID), "DualShock4GamepadHID");
        Paths<DualSenseGamepadHID>(nameof(DualSenseGamepadHID), "DualSenseGamepadHID");
        Console.WriteLine(checks);
    }
}
