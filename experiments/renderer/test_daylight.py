"""Numerical checks for the fixed-time viewer lighting sampler."""
import unittest

from experiments.renderer.daylight import _curve, _gradient, _sample


def key(time, value, slope=0):
    return dict(time=time, value=value, inSlope=slope, outSlope=slope, weightedMode=0)


class DaylightTests(unittest.TestCase):
    def test_curve_uses_tangent_and_duration(self):
        curve = dict(m_Curve=[key(2, 0, 1), key(6, 1)])
        self.assertEqual(_curve(curve, 0), 0)
        self.assertEqual(_curve(curve, 4), 1)
        self.assertEqual(_curve(curve, 12), 1)
        curve["m_Curve"][0]["weightedMode"] = 2
        with self.assertRaises(ValueError):
            _curve(curve, 3)

    def test_gradient_separate_alpha_and_rgb_stops(self):
        gradient = dict(m_Mode=0, m_NumColorKeys=2, m_NumAlphaKeys=2,
                        ctime0=0, ctime1=65535, atime0=0, atime1=21845,
                        key0=dict(r=0, g=1, b=1, a=1), key1=dict(r=1, g=0, b=1, a=0))
        self.assertEqual(_gradient(gradient, 12), dict(r=.5, g=.5, b=1, a=0))
        self.assertEqual(_gradient(gradient, 4)["a"], .5)

    def test_solar_time_drives_intensity(self):
        clock = dict(timeMode=0, latitude=0, longitude=30, utc=0, setTimelineByCurve=True,
                     dayLengthCurve=dict(m_Curve=[key(0, 0, .5), key(24, 12, .5)]))
        lighting = dict(ambientIntensity=dict(propertyType=0, slider=.7),
                        skyReflectionIntensity=dict(propertyType=0, slider=1),
                        directionalLightIntensity=dict(propertyType=1,
                            timelineCurve=dict(m_Curve=[key(0, 0, 1), key(24, 24, 1)])))
        for field in ("directionalLightColor", "ambientSkyColor", "ambientEquatorColor", "ambientGroundColor"):
            lighting[field] = dict(propertyType=0, color=dict(r=1, g=1, b=1, a=1))
        sample = _sample(clock, lighting)
        self.assertEqual(sample["hour"], 4.5)
        self.assertEqual(sample["directionalLightIntensity"], 4.5)
        self.assertEqual(sample["ambientIntensity"], .7)


if __name__ == "__main__":
    unittest.main()
