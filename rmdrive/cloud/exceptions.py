# Copyright 2019 Stijn Van Campenhout
# Copyright 2020-2021 Robert Schroll
# This file is part of rM Drive and is distributed under the MIT license.


class AuthError(Exception):
    """Authentication error"""


class DocumentNotFound(Exception):
    """Could not find a requested document"""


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
