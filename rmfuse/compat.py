# Copyright 2025 RMfuse contributors
# This file is part of RMfuse and is distributed under the MIT license.

"""Compatibility shims for dependencies.

rmrl uses `pkg_resources` only to look up its own version number.  Recent
releases of setuptools no longer provide `pkg_resources`, so we supply a
minimal stand-in when it is missing.
"""

import sys
import types

try:
    import pkg_resources  # noqa: F401
except ImportError:
    from importlib import metadata as _metadata

    class _Distribution:
        def __init__(self, name):
            self.project_name = name
            try:
                self.version = _metadata.version(name)
            except _metadata.PackageNotFoundError:
                self.version = '0'

    _shim = types.ModuleType('pkg_resources')
    _shim.get_distribution = _Distribution
    sys.modules['pkg_resources'] = _shim
