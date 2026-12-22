from aiohttp import ClientError

from homeassistant.components.notify import NotifyEntity, NotifyEntityFeature
from homeassistant.config_entries import ConfigEntry
from homeassistant.exceptions import HomeAssistantError
from homeassistant.helpers.aiohttp_client import async_get_clientsession
from homeassistant.helpers.entity import DeviceInfo
from homeassistant.helpers.entity_platform import AddEntitiesCallback
from homeassistant.core import HomeAssistant

from .const import CONF_HOST, CONF_PORT, CONF_TOKEN, DOMAIN


async def async_setup_entry(
    hass: HomeAssistant,
    entry: ConfigEntry,
    async_add_entities: AddEntitiesCallback,
) -> None:
    async_add_entities([NestHubNotifyEntity(entry)])


class NestHubNotifyEntity(NotifyEntity):
    _attr_supported_features = NotifyEntityFeature.TITLE

    def __init__(self, entry: ConfigEntry) -> None:
        self._entry = entry
        self._attr_name = entry.title
        self._attr_unique_id = entry.entry_id
        self._attr_device_info = DeviceInfo(
            identifiers={(DOMAIN, entry.entry_id)},
            name=entry.title,
            manufacturer="NestHub",
            model="Smart display",
        )

    async def async_send_message(self, message: str, title: str | None = None, **kwargs) -> None:
        data = {"message": message}
        if title:
            data["title"] = title

        host = self._entry.data[CONF_HOST]
        port = self._entry.data[CONF_PORT]
        url = f"http://{host}:{port}/api/notify"
        headers = {"Authorization": f"Bearer {self._entry.data[CONF_TOKEN]}"}
        try:
            async with async_get_clientsession(self.hass).post(
                url, json=data, headers=headers, timeout=10
            ) as response:
                response.raise_for_status()
        except (ClientError, TimeoutError) as error:
            raise HomeAssistantError(
                f"Could not deliver notification to {self._entry.title}"
            ) from error
