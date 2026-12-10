from pathlib import Path

from setuptools import Distribution, setup
from setuptools.command.bdist_wheel import bdist_wheel


class BundledBinaries(Distribution):
    def has_ext_modules(self):
        # Use platlib for the prebuilt binaries. There are no Extension sources.
        return True


class NativeWheel(bdist_wheel):
    def finalize_options(self):
        super().finalize_options()
        if not (Path(__file__).parent / "exreader/_native").is_dir():
            raise RuntimeError("Build the bundled native libraries with bindings/python/build_wheel.py")

    def get_tag(self):
        return "py3", "none", super().get_tag()[2]


setup(distclass=BundledBinaries, cmdclass={"bdist_wheel": NativeWheel})
