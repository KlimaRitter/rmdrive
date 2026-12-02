# Copyright 2020-2021 Robert Schroll
# This file is part of rM Drive and is distributed under the MIT license.

import datetime


def now():
    return datetime.datetime.now(datetime.timezone.utc)


def from_ms(value):
    """Convert a millisecond timestamp (as found in .metadata files) to a datetime"""
    try:
        return datetime.datetime.fromtimestamp(int(value) / 1000, datetime.timezone.utc)
    except (TypeError, ValueError, OverflowError, OSError):
        return datetime.datetime.fromtimestamp(0, datetime.timezone.utc)


def to_ms(dt):
    return str(int(dt.timestamp() * 1000))
