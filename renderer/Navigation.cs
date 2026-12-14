using System;
using System.Collections;
using System.IO;
using UnityEngine;
using UnityEngine.InputSystem;
using UnityEngine.SceneManagement;

namespace Renderer
{
    public sealed partial class IslandView
    {
        (string name, Vector3 pos, Vector3 rot)[] views;
        int viewIndex, islandIndex;
        string title;
        float yaw, pitch;
        bool help = true;
        readonly bool previewHud = Environment.GetEnvironmentVariable("FOY_PREVIEW_HUD") == "1";

        static (string, Vector3, Vector3) View(string name, float x, float y, float z, float pitch, float yaw)
            => (name, new Vector3(x,y,z), new Vector3(pitch,yaw,0));

        void SelectIsland(int index)
        {
            islandIndex = index;
            string path = SceneUtility.GetScenePathByBuildIndex(index);
            switch (Path.GetFileNameWithoutExtension(path))
            {
                case "Island_Of_Hope":
                    title = "Island of Hope";
                    views = new[] {
                        View("beach",-932,62,-1595,12.6f,39.9f),
                        View("shore",-907.66f,46.8f,-1556.54f,3,21.5f),
                        View("water",-832,57,-1524,20.3f,299),
                        View("sea",-1020,48,-1665,12,48),
                        View("palms",76,52.64f,-692,7,90),
                        View("forest",-380,84.95f,-518,3,210)
                    };
                    break;
                case "Island_Copper":
                    title = "Copper Island";
                    views = new[] { View("copper-aerial",28,82,-1407,14,330),
                                    View("copper-ocotillo",-100,74.22f,-824,1,90) };
                    break;
                case "Island_Iron":
                    title = "Iron Island";
                    views = new[] { View("iron-aerial",5,82,430,14,165),
                                    View("iron-pine",444,80.4f,144,3,180) };
                    break;
                case "Sulfur_Island":
                    title = "Sulfur Island";
                    views = new[] { View("sulfur-aerial",13,82,447,14,150),
                                    View("sulfur-mangrove",210,47.99f,182,5,90) };
                    break;
                case "Bimini":
                    title = "Bimini";
                    views = new[] { View("bimini-aerial",-105,82,-25,12,345),
                                    View("bimini-rainforest",56,61.4f,380,-2,270) };
                    break;
                default: throw new InvalidDataException("Unknown island in test player");
            }
            SetView(0);
        }

        IEnumerator LoadIsland(int index)
        {
            loading = true;
            var next = SceneManager.LoadSceneAsync(index, LoadSceneMode.Single);
            next.allowSceneActivation = false;
            while (next.progress < .9f) yield return null;
            yield return new WaitForEndOfFrame();
            // Unloading unused assets can release targets before their cameras.
            // Include inactive prefab assets and hidden depth cameras. Wait
            // until the last frame so effects cannot rebind while streaming.
            int sceneTargets = 0, assetTargets = 0;
            foreach (var c in Resources.FindObjectsOfTypeAll<Camera>())
            {
                if (!c || c == eye || !c.targetTexture) continue;
                if (c.gameObject.scene.IsValid())
                {
                    c.enabled = false;
                    ++sceneTargets;
                }
                else ++assetTargets;
                if (RenderTexture.active == c.targetTexture) RenderTexture.active = null;
                c.targetTexture = null;
            }
            Debug.Log($"Detached camera targets scene={sceneTargets} assets={assetTargets}");
            next.allowSceneActivation = true;
            yield return next;
            yield return null;
            loading = false;
        }

        void Navigate()
        {
            var keys = Keyboard.current;
            if (keys == null || !Application.isFocused) return;
            if (keys.escapeKey.wasPressedThisFrame) Application.Quit();
            if (keys.hKey.wasPressedThisFrame) help = !help;
            if (keys.tKey.wasPressedThisFrame && supportsTemporal) ChooseTemporal(!Temporal);
            for (int i = 0; i < SceneManager.sceneCountInBuildSettings; ++i)
                if (keys[(Key)((int)Key.Digit1 + i)].wasPressedThisFrame)
                {
                    if (i == islandIndex) SetView(0);
                    else StartCoroutine(LoadIsland(i));
                    return;
                }
            if (keys.tabKey.wasPressedThisFrame) SetView((viewIndex + 1) % views.Length);
            float dt = Mathf.Min(.06f, Time.unscaledDeltaTime);
            float turn = 75 * dt;
            var mouse = Mouse.current;
            if (mouse != null && mouse.leftButton.isPressed)
            {
                Vector2 look = mouse.delta.ReadValue() * .16f;
                yaw += look.x;
                pitch -= look.y;
            }
            yaw += turn * (keys.rightArrowKey.ReadValue() - keys.leftArrowKey.ReadValue());
            pitch += turn * (keys.downArrowKey.ReadValue() - keys.upArrowKey.ReadValue());
            pitch = Mathf.Clamp(pitch,-89,89);
            var camera = eye.transform;
            camera.rotation = Quaternion.Euler(pitch,yaw,0);
            Vector3 motion = camera.forward * (keys.wKey.ReadValue() - keys.sKey.ReadValue())
                           + camera.right * (keys.dKey.ReadValue() - keys.aKey.ReadValue())
                           + Vector3.up * (keys.eKey.ReadValue() - keys.qKey.ReadValue());
            float rate = keys.shiftKey.isPressed ? 60 : 8;
            camera.position += Vector3.ClampMagnitude(motion, 1) * (rate * dt);
        }

        GUIStyle heading, hints;
        void OnGUI()
        {
            if (coastPreview)
            {
                GUI.DrawTexture(new Rect(0,0,Screen.width,Screen.height), coastPreview, ScaleMode.ScaleAndCrop);
                return;
            }
            if ((automated && !previewHud) || (!help && !loading) || views == null) return;
            if (heading == null)
            {
                heading = new GUIStyle(GUI.skin.label) { fontSize = 17, fontStyle = FontStyle.Bold };
                hints = new GUIStyle(GUI.skin.label) { fontSize = 13 };
                heading.normal.textColor = Color.white;
                hints.normal.textColor = new Color(.83f,.93f,.96f);
            }
            float scale = Mathf.Clamp(Mathf.Min(Screen.width / 1280f, Screen.height / 720f), 1f, 2f);
            // Render type at the backing pixel size so Retina text stays sharp.
            heading.fontSize = Mathf.RoundToInt(17 * scale);
            hints.fontSize = Mathf.RoundToInt(13 * scale);
            Rect Area(int x, int y, int w, int h) => new Rect(Mathf.Round(x*scale), Mathf.Round(y*scale),
                                                             Mathf.Round(w*scale), Mathf.Round(h*scale));
            var previous = GUI.color;
            GUI.color = new Color(.024f,.067f,.09f,.87f);
            GUI.DrawTexture(Area(18,18,344,loading ? 44 : 140),Texture2D.whiteTexture);
            GUI.color = new Color(.2f,.81f,.72f);
            GUI.DrawTexture(Area(18,18,3,loading ? 44 : 140),Texture2D.whiteTexture);
            GUI.color = Color.white;
            GUI.Label(Area(34,26,312,28),loading ? "Loading island…" : title, heading);
            if (!loading)
            {
                GUI.Label(Area(34,53,318,22),"1–5   Islands      Tab   Next view      H   Hide",hints);
                GUI.Label(Area(34,77,318,22),"WASD   Fly      Q / E   Height      Shift   Fast",hints);
                GUI.Label(Area(34,101,318,22),"Drag or arrow keys   Look      Esc   Quit",hints);
                GUI.Label(Area(34,125,318,22),supportsTemporal ? $"T   Toggle anti-aliasing      {AAName}" :
                          $"Anti-aliasing   {AAName}",hints);
            }
            GUI.color = previous;
        }
    }
}
