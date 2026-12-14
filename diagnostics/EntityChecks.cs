// Disposable observer for the game's own completed host save and restore.
// No files, state generation, component creation, name values or IDs in the report.
using System;
using System.Collections.Generic;
using System.Reflection;
using CommonGameSpecific.Serialization;
using Model.Entities;
using UnityEngine;
using Saves = CommonGameSpecific.Serialization.GlobalSerializationManager;

namespace FoyDiagnostics
{
    public sealed partial class StartupProbe
    {
        void CheckStoredChildren()
        {
            string phase = reload ? "reload" : "save";
            string fields = $"\"phase\":\"{phase}\"";
            try
            {
                if (!hostTest || Saves.IsSaving || (reload && !restored))
                {
                    Emit("entity_check", fields + ",\"available\":false");
                    return;
                }
                var field = typeof(Saves).GetField("_saveData", BindingFlags.NonPublic | BindingFlags.Static);
                if (!(field?.GetValue(null) is Saves.SaveData snapshot) || snapshot.Saves == null)
                {
                    Emit("entity_check", fields + ",\"available\":false");
                    return;
                }

                // Count missing-name components independently of the snapshot.
                // TryGetExistingGUID is read-only. Avoid Entity.GUID, Id and GetEntityComponent.
                int live = 0, liveWithId = 0;
                foreach (var child in UnityEngine.Object.FindObjectsByType<Entity>(FindObjectsSortMode.None))
                {
                    if (!child || !child.Parent || !child.GetComponent<EntityStateSerializer>()
                        || child.GetComponent<EntityName>()) continue;
                    ++live;
                    if (child.TryGetExistingGUID(out _)) ++liveWithId;
                }

                var pending = new Stack<EntityState>();
                foreach (var states in snapshot.Saves.Values)
                    if (states != null)
                        foreach (var state in states)
                            if (state is EntityState root) pending.Push(root);
                var seen = new HashSet<EntityState>();
                var matchedIds = new HashSet<CGUID>();
                int saved = 0, unnamed = 0, singles = 0, parents = 0, matched = 0;
                int serializers = 0, packets = 0, typesMatched = 0, registered = 0;
                while (pending.Count > 0)
                {
                    var parent = pending.Pop();
                    if (!seen.Add(parent) || parent.Children == null) continue;
                    for (int i = 0; i < parent.Children.Count; ++i)
                    {
                        if (!(parent.Children[i] is EntityState state)) continue;
                        pending.Push(state);
                        if (!String.IsNullOrEmpty(state.EntityName)) continue;
                        ++saved;
                        packets += state.Packets?.Count ?? 0;
                        if (state.EntityName != null) continue;  // Empty string does not guarantee indexed restore.
                        ++unnamed;
                        if (parent.EntityGUID.Equals(default(CGUID))) continue;
                        var owner = Entity.Find(parent.EntityGUID);  // Existing cache lookup only.
                        if (!owner || !owner.TryGetExistingGUID(out var id) || !id.Equals(parent.EntityGUID)) continue;
                        ++parents;
                        // Match the stock null-name restoration order, including descendant count.
                        var children = new List<Entity>(owner.GetChildEntity());
                        if (children.Count != parent.Children.Count) continue;
                        if (children.Count == 1) ++singles;
                        var child = children[i];
                        if (!child || !child.TryGetExistingGUID(out var existing) || !existing.Equals(state.EntityGUID))
                            continue;
                        ++matched;
                        matchedIds.Add(existing);
                        if (child.GetComponent<EntityStateSerializer>()) ++serializers;
                        var types = new List<Type>();
                        foreach (var component in child.EnumerateComponents()) if (component) types.Add(component.GetType());
                        registered += types.Count;
                        if (state.Packets != null)
                            foreach (var packet in state.Packets)
                                if (types.Remove(packet.Type)) ++typesMatched;
                    }
                }
                Emit("entity_check", fields + $",\"available\":true,\"live_unnamed\":{live},\"live_with_id\":{liveWithId}" +
                    $",\"saved\":{saved},\"null_names\":{unnamed},\"parents_found\":{parents},\"single_child\":{singles}" +
                    $",\"matched\":{matched},\"unique_matches\":{matchedIds.Count},\"unmatched\":{saved - matched}" +
                    $",\"serializers\":{serializers},\"packets\":{packets},\"registered\":{registered},\"types_matched\":{typesMatched}");
            }
            catch (Exception)
            {
                Emit("entity_check", fields + ",\"available\":false");
            }
        }
    }
}
