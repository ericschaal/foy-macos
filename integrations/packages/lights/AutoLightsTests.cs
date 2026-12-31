// Compile with AutoLights.cs in the offline logic fixture.
using System;
using System.Collections.Generic;
using Common.Islander;
using FoyAutoLights;
using Model;
using Model.Entities;
using UnityEngine;

namespace UnityEngine
{
    public class MonoBehaviour
    {
        protected static void DontDestroyOnLoad(GameObject root) {}
    }
    public class GameObject
    {
        public static AutoLights Lights;
        public GameObject(string name) {}
        public void AddComponent<T>() where T : MonoBehaviour, new() => Lights = new T() as AutoLights;
    }
    enum RuntimeInitializeLoadType { BeforeSceneLoad }
    class RuntimeInitializeOnLoadMethodAttribute : Attribute
    {
        public RuntimeInitializeOnLoadMethodAttribute(RuntimeInitializeLoadType type) {}
    }
    static class Time { public static double realtimeSinceStartupAsDouble; }
    static class Debug { public static void Log(string message) {} }
}

namespace Common.Islander
{
    static class LoadManager { public static bool RestoringFromSave; }
}

namespace Model
{
    enum FuelType { FirewoodFuel, CoalFuel, OilFuel }
    static class GameSceneManager { public static bool GameWasLoaded; }
    class GameManagerAdapter
    {
        public static readonly GameManagerAdapter Instance = new();
        public static bool Alive, IsCoopMode;
        public readonly Clock TimeSystem = new();
    }
    class Clock
    {
        public bool IsInit, TransitionPause, Day;
        public bool LightDayTime() => Day;
    }
}

namespace Model.Entities
{
    class ArkComponent {}
    class Sync { public bool ready, IsOwner; }
    class CampfireBehavior
    {
        public static readonly List<CampfireBehavior> Instances = new();
        public readonly long EntityRuntimeUniqueId = Instances.Count;
        public CampfireBehavior Owner => this;
        public CampfireBehavior Time => this;
        public Sync SyncedObject;
        public ArkComponent Ark;
        public T GetComponentInParent<T>() where T : class => Ark as T;
        public FuelType FuelType = FuelType.OilFuel;
        public float Fuel = 10;
        public bool IsOn, IsPersistent, IsOnline = true;
        public int Calls;
        public CampfireBehavior() => Instances.Add(this);
        public void TurnOn() { IsOn = true; Calls++; }
        public void TurnOff() { IsOn = false; Calls++; }
    }
}

class AutoLightsTests
{
    static void Check(bool ok, string step)
    {
        if (!ok) throw new Exception(step);
    }

    static void Main()
    {
        AutoLights.Boot();
        var lights = GameObject.Lights;
        AutoLights.Boot();
        Check(lights == GameObject.Lights, "duplicate boot");
        var clock = GameManagerAdapter.Instance.TimeSystem;
        var lamp = new CampfireBehavior { IsOn = true };
        var empty = new CampfireBehavior { Fuel = 0 };
        var blueprint = new CampfireBehavior { IsOnline = false };
        var wood = new CampfireBehavior { FuelType = FuelType.FirewoodFuel, IsOn = true };
        var coal = new CampfireBehavior { FuelType = FuelType.CoalFuel };
        var maze = new CampfireBehavior { IsPersistent = true };
        var ship = new CampfireBehavior { IsPersistent = true, Ark = new() };
        clock.Day = true;
        lights.LateUpdate();
        GameSceneManager.GameWasLoaded = GameManagerAdapter.Alive = true;
        lights.LateUpdate();
        clock.IsInit = LoadManager.RestoringFromSave = true;
        lights.LateUpdate();
        LoadManager.RestoringFromSave = false;
        clock.TransitionPause = true;
        lights.LateUpdate();
        Check(lamp.Calls == 0, "menu and load");
        clock.TransitionPause = false;
        lights.LateUpdate();
        Check(!lamp.IsOn && lamp.Calls == 1, "day load");
        clock.Day = false;
        lights.LateUpdate();
        Check(lamp.IsOn && ship.IsOn && lamp.Calls == 2, "dusk during fast forward");
        Check(wood.Calls + coal.Calls + maze.Calls + blueprint.Calls + empty.Calls == 0, "excluded lights");
        lamp.IsOn = false;
        blueprint.IsOnline = true;
        empty.Fuel = 1;
        var added = new CampfireBehavior();
        Time.realtimeSinceStartupAsDouble++;
        lights.LateUpdate();
        Check(!lamp.IsOn && added.IsOn && blueprint.IsOn && empty.IsOn, "manual off, placement and refuel");
        empty.IsOn = false;
        empty.Fuel = 0;
        Time.realtimeSinceStartupAsDouble++;
        lights.LateUpdate();
        Check(empty.Calls == 1, "no ignition after burnout");
        empty.Fuel = 2;
        Time.realtimeSinceStartupAsDouble++;
        lights.LateUpdate();
        Check(empty.IsOn && empty.Calls == 2 && empty.Fuel == 2, "refueled after burnout");
        clock.Day = true;
        lights.LateUpdate();
        Check(!added.IsOn && !ship.IsOn && !empty.IsOn && lamp.Calls == 2, "dawn");
        added.IsOn = true;
        var placed = new CampfireBehavior { IsOn = true };
        lights.LateUpdate();
        Check(placed.IsOn, "no repeat scan in the same frame");
        Time.realtimeSinceStartupAsDouble++;
        lights.LateUpdate();
        Check(added.IsOn && !placed.IsOn, "manual on and placement by day");
        GameSceneManager.GameWasLoaded = false;
        lights.LateUpdate();
        GameSceneManager.GameWasLoaded = true;
        lights.LateUpdate();
        Check(!added.IsOn, "same daytime reload clears manual changes");
        GameManagerAdapter.IsCoopMode = true;
        var pending = new CampfireBehavior { SyncedObject = new() { IsOwner = true } };
        var remote = new CampfireBehavior { SyncedObject = new() { ready = true } };
        clock.Day = false;
        lights.LateUpdate();
        Check(!pending.IsOn && !remote.IsOn && !lamp.IsOn, "wait for local ownership");
        pending.SyncedObject.ready = remote.SyncedObject.IsOwner = true;
        Time.realtimeSinceStartupAsDouble++;
        lights.LateUpdate();
        Check(pending.IsOn && remote.IsOn, "ready and transferred");
        remote.SyncedObject.IsOwner = false;
        clock.Day = true;
        lights.LateUpdate();
        Check(!pending.IsOn && remote.IsOn, "no remote extinguish");
        Console.WriteLine("FoY automatic light checks passed");
    }
}
