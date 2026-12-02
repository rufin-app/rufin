import { init as ui } from "./ui.js";
import { init as library } from "./library.js";
import { init as player } from "./player.js";
import { init as queue } from "./queue.js";
import { init as sources } from "./sources.js";
import { init as menus } from "./menus.js";
import { init as mix } from "./mix.js";
import { init as connection } from "./connection.js";
import { initPins } from "./pins.js";
import { init as connect } from "./connect.js";
import { init as rooms } from "./rooms.js";

import { init as equalizer } from "./equalizer.js";
import { init as preferences } from "./preferences.js";
import { init as metadata } from "./metadata.js";
import { init as smartPlaylists } from "./smart-playlists.js";
import { init as radio } from "./radio.js";
import { init as playlistEdit } from "./playlist-edit.js";
import { init as command } from "./command.js";

ui();
library();
player();
queue();
sources();
menus();
mix();
initPins();
connection();
connect();
rooms();

equalizer();
preferences();
metadata();
smartPlaylists();
radio();
playlistEdit();
command();
