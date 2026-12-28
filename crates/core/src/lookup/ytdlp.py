# Runs yt-dlp without two things that only make a YouTube lookup take longer. The first
# argument is the cache folder, the rest are yt-dlp's own.
import sys
from pathlib import Path

import yt_dlp

cache = sys.argv[1]
# A yt-dlp that no longer has these parts runs as it is.
try:
    from yt_dlp.extractor.youtube import YoutubeIE
    from yt_dlp.extractor.youtube.jsc._builtin.ejs import EJSBaseJCP

    # Keep what it works out from YouTube's player. yt-dlp has this turned off because it
    # never deletes the old ones. YouTube hands out two at a time while it changes them.
    EJSBaseJCP._ENABLE_PREPROCESSED_PLAYER_CACHE = True
    players = Path(cache, "challenge-solver").glob("player*")
    for old in sorted(players, key=lambda file: file.stat().st_mtime)[:-3]:
        old.unlink()
    # It writes an address in each of these formats for captions in every language. Relay
    # reads none of them.
    YoutubeIE._SUBTITLE_FORMATS = YoutubeIE._SUBTITLE_FORMATS[:1]
except (ImportError, AttributeError, OSError):
    pass

yt_dlp.main(["--cache-dir", cache, *sys.argv[2:]])
