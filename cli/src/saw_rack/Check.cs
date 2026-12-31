using System;
using System.IO;
using System.Linq;
using System.Reflection;
using System.Runtime.Serialization;
using CommonGameSpecific;
using Model;
using Newtonsoft.Json.Linq;
using PhoGa;

sealed class Check : ItemsDB
{
    static void Require(bool ok, string step)
    {
        if (!ok) throw new InvalidOperationException(step);
    }

    static void Main(string[] args)
    {
        bool patched = args[0] == "patched";
        var catalog = new Check();
        var db = (DataStorageSpecific)FormatterServices.GetUninitializedObject(typeof(DataStorageSpecific));
        typeof(DataStorageSpecific).GetProperty("ItemsDB").SetValue(db, catalog);
        DataStorageSpecific.Instance = db;
        using var items = new StreamReader(Assembly.GetExecutingAssembly().GetManifestResourceStream("items"));
        var rack = new ResourcesContainer(ContainerLimitType.Quantity, 13, ContentFilter.Handheld);
        var books = new ResourcesContainer(ContainerLimitType.Quantity, 13, ContentFilter.Book);
        var bag = new ResourcesContainer(ContainerLimitType.None, 0, ContentFilter.None);
        var chest = new ResourcesContainer(ContainerLimitType.Weight, 10, ContentFilter.None);
        string[] saws = { "TOOL_STONE_SAW", "TOOL_OBSIDIAN_SAW", "TOOL_COPPER_SAW", "TOOL_IRON_SAW" };
        foreach (var item in JObject.Parse(items.ReadToEnd())["Entities"])
        {
            var info = item.ToObject<ItemInfo>();
            info.SlotType = Equipment.ParseItemsSlot(item["Slot"]?.ToObject<string[]>());
            catalog._dictionary.Add(info.Id, info);
            bool saw = saws.Contains(info.Id);
            if (saw) Require(!info.CanBeInSlot, info.Id);
            bool handheld = info.SlotType == EquipmentSlotType.HAND;
            Require(rack.GetFreeSpace(info, out _) == (handheld || (patched && saw) ? 13 * info.StackSize : 0), info.Id);
            Require(books.GetFreeSpace(info, out _) == (info.Type == "Books" ? 13 * info.StackSize : 0), info.Id);
            Require(chest.GetFreeSpace(info, out _) == (info.Weight > 0 ? (int)(10.01f / info.Weight) : int.MaxValue), info.Id);
            Require(bag.GetFreeSpace(info, out _) == int.MaxValue, info.Id);
        }
        var stones = ResourceStack.CreateResourceStack("RES_STONE_ROUNDED", 1);
        Require(rack.AddFromResourceStack(stones) == 0 && !stones.Empty, "reject stone");
        var box = new ResourcesContainer(ContainerLimitType.Quantity, 1, ContentFilter.None);
        Require(box.AddResourceStack(stones), "partial stack");
        Require(box.GetFreeSpace(stones.ItemInfo, out _) == stones.ItemInfo.StackSize - 1, "stack space");
        foreach (string id in saws)
        {
            var stack = ResourceStack.CreateResourceStack(id, 1);
            stack.First().Durability = 0.37f;
            Require(bag.AddResourceStack(stack), "load bag");
            rack.DisallowAdding = true;
            Require(!rack.HasPlace(stack.ItemInfo, 1, out var error) && error == "CONTAINER_DISALLOW_ADDING", "locked");
            rack.DisallowAdding = false;
            Require(rack.AddFromResourceStack(stack) == (patched ? 1 : 0) && stack.Empty == patched, id);
        }
        if (!patched) return;
        // Only round-trip data created here, using the game's own serialization binder.
        using var save = new MemoryStream();
        var format = new System.Runtime.Serialization.Formatters.Binary.BinaryFormatter {
            Binder = new CommonGameSpecific.Serialization.CustomSerializationBinder()
        };
        format.Serialize(save, rack);
        save.Position = 0;
        rack = (ResourcesContainer)format.Deserialize(save);
        Require(rack.StacksCount == 4 && rack.HasPlace(catalog[saws[0]], 1, out _), "reload");
        var mirror = new ResourcesContainer(ContainerLimitType.Quantity, 13, ContentFilter.Handheld);
        ResourceContainerSyncerBase.DeserializeResources(mirror, ResourceContainerSyncerBase.SerializeResources(rack));
        foreach (string id in saws)
        {
            var item = mirror.TakeResource(id);
            Require(item != null && item.Durability == 0.37f && bag.AddResource(item), "withdraw " + id);
        }
        Require(mirror.StacksCount == 0 && bag.StacksCount == 4, "round trip");
        for (int i = 4; i < 13; ++i)
            Require(rack.AddResourceStack(ResourceStack.CreateResourceStack(saws[0], 1)), "fill");
        Require(!rack.HasPlace(catalog[saws[0]], 1, out var full) && full == "CONTAINER_NO_PLACE", "full");
    }
}
