using System;
using System.Reflection;

namespace UnityEngine.Rendering.PostProcessing
{
    // This camera effect shares scene depth but keys its mask and jump-flood
    // textures on Screen size. Keep its cache key separate from the dispatch size.
    sealed class SelectionTargets
    {
        readonly Behaviour m_Effect;
        readonly FieldInfo m_Width, m_Height;
        readonly Action m_Compute;
        // FieldInfo takes boxed values. Reuse them across frames.
        readonly object m_ScreenWidth, m_ScreenHeight, m_WidthPixels, m_HeightPixels;

        internal static SelectionTargets Bind(Camera camera, RenderTexture input)
        {
            var effect = camera.GetComponent("SelectionOutlineRendererV2") as Behaviour;
            return effect ? new SelectionTargets(effect, input) : null;
        }

        SelectionTargets(Behaviour effect, RenderTexture input)
        {
            var type = effect.GetType();
            FieldInfo Field(string name, Type expected)
            {
                var field = type.GetField(name, BindingFlags.Instance | BindingFlags.NonPublic);
                if (field?.FieldType != expected) throw new MissingFieldException(type.Name, name);
                return field;
            }

            m_Effect = effect;
            m_Width = Field("_width", typeof(int));
            m_Height = Field("_height", typeof(int));
            m_Compute = (Action)Delegate.CreateDelegate(typeof(Action), effect, "ComputeData");
            var check = (Action)Delegate.CreateDelegate(typeof(Action), effect, "CheckTextures");
            check();
            m_ScreenWidth = m_Width.GetValue(effect);
            m_ScreenHeight = m_Height.GetValue(effect);
            m_WidthPixels = input.width;
            m_HeightPixels = input.height;

            try
            {
                foreach (var name in new[] { "_data", "_jfaInit", "_jfaPass1", "_jfaPass2" })
                {
                    var target = (RenderTexture)Field(name, typeof(RenderTexture)).GetValue(effect);
                    target.Release();
                    target.width = input.width;
                    target.height = input.height;
                    if (!target.Create()) throw new InvalidOperationException("Cannot resize selection target " + name);
                }
            }
            catch
            {
                Restore();
                throw;
            }
        }

        // Run after the effect records its screen-sized commands. ComputeData
        // clears and replaces the same buffer, preserving camera event order.
        internal void Record()
        {
            if (!m_Effect || !m_Effect.isActiveAndEnabled) return;
            try
            {
                m_Width.SetValue(m_Effect, m_WidthPixels);
                m_Height.SetValue(m_Effect, m_HeightPixels);
                m_Compute();
            }
            finally
            {
                m_Width.SetValue(m_Effect, m_ScreenWidth);
                m_Height.SetValue(m_Effect, m_ScreenHeight);
            }
        }

        internal void Restore()
        {
            // Invalidate the cache so the owner recreates native textures on its next render.
            if (m_Effect) m_Width.SetValue(m_Effect, -1);
        }
    }
}
