fx_version 'cerulean'
game 'gta6'
description 'vimp basic-gamemode: freeroam'

resource_type 'gametype' { name = 'Freeroam' }

dependencies { 'mapmanager', 'spawnmanager' }

server_script 'server.lua'
client_script 'client.lua'
