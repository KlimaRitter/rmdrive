# Original code: Copyright 2019 Stijn Van Campenhout (rmapy) and
# Copyright 2020-2021 Robert Schroll (rmcl/RMfuse), MIT license
# (see LICENSES/MIT-rmapy.txt and LICENSES/MIT-RMfuse.txt).
# Changes: Copyright 2025-2026 the rM Drive contributors.
# This file is part of rM Drive, distributed under the GNU General Public
# License, version 3 or later (SPDX-License-Identifier: GPL-3.0-or-later).


class AuthError(Exception):
    """Authentication error"""


class ApiError(Exception):
    """The reMarkable Cloud returned an error"""
    def __init__(self, msg, response=None):
        self.response = response
        super().__init__(msg)


class ConflictError(ApiError):
    """The cloud was modified by another client while we were updating it"""


class RenderError(Exception):
    """A document could not be rendered with its annotations"""


class VirtualItemError(Exception):
    """An operation can not be done on a virtual item."""
