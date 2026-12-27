// CPU fixture for the screen-sized selection effect. No player code is bundled.
using System;

namespace UnityEngine.Rendering.PostProcessing
{
    class Behaviour : Resource
    {
        public bool isActiveAndEnabled = true;
    }

    class RenderTexture : Resource
    {
        public int width, height, releases;
        public bool fail;
        public void Release() => ++releases;
        public bool Create() => !fail;
    }

    public sealed partial class PostProcessLayer
    {
        sealed class Selection : Behaviour
        {
            int _width = -1, _height = -1;
            readonly RenderTexture _data = new RenderTexture(), _jfaInit = new RenderTexture(),
                _jfaPass1 = new RenderTexture(), _jfaPass2 = new RenderTexture();

            public (int, int) Key => (_width, _height);
            public (int, int) dispatch;
            public int calls;
            public bool fail;
            public RenderTexture[] Targets => new[] { _data, _jfaInit, _jfaPass1, _jfaPass2 };

            public void CheckTextures()
            {
                if (Key == (1324, 806)) return;
                (_width, _height) = (1324, 806);
                foreach (var t in Targets) (t.width, t.height) = Key;
            }

            void ComputeData()
            {
                ++calls;
                dispatch = Key;
                if (fail) throw new InvalidOperationException("fixture dispatch");
            }
        }

        static void SelectionChecks()
        {
            var camera = new Camera();
            var input = new RenderTexture { width = 993, height = 605 };
            Check(SelectionTargets.Bind(camera, input) == null, "camera without selection");
            var selection = new Selection();
            camera.selection = selection;
            var targets = SelectionTargets.Bind(camera, input);
            targets.Record();
            selection.CheckTextures();
            targets.Record();
            Check(selection.Key == (1324, 806), "screen cache key");
            Check(selection.dispatch == (993, 605) && selection.calls == 2, "physical dispatch");
            foreach (var t in selection.Targets)
                Check((t.width, t.height) == selection.dispatch && t.releases == 1, "stable selection target");

            selection.isActiveAndEnabled = false;
            targets.Record();
            Check(selection.calls == 2, "inactive effect");
            selection.isActiveAndEnabled = true;
            selection.fail = true;
            try { targets.Record(); throw new Exception("missing dispatch failure"); }
            catch (InvalidOperationException) { Check(selection.Key == (1324, 806), "restore after dispatch failure"); }
            targets.Restore();
            selection.CheckTextures();
            foreach (var t in selection.Targets)
                Check((t.width, t.height) == (1324, 806), "restore after disable");

            selection.Targets[2].fail = true;
            try { SelectionTargets.Bind(camera, input); throw new Exception("missing allocation failure"); }
            catch (InvalidOperationException) { selection.CheckTextures(); }
            foreach (var t in selection.Targets)
                Check((t.width, t.height) == (1324, 806), "restore after allocation failure");
        }
    }
}
