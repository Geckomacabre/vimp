-- Resource metadata helpers shared by both sides.
MapManager = {}

function MapManager.typeOf(res)
  return GetResourceMetadata(res, 'resource_type', 0)
end

function MapManager.extraOf(res)
  local s = GetResourceMetadata(res, 'resource_type_extra', 0)
  if not s then return {} end
  return json.decode(s) or {}
end
