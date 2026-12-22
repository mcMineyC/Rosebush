import voluptuous as vol

from homeassistant import config_entries
from homeassistant.const import CONF_NAME

from .const import CONF_HOST, CONF_PORT, CONF_TOKEN, DOMAIN


class NestHubNotifyConfigFlow(config_entries.ConfigFlow, domain=DOMAIN):
    VERSION = 1

    async def async_step_user(self, user_input=None):
        errors = {}
        if user_input is not None:
            host = user_input[CONF_HOST].strip().strip("/")
            name = user_input[CONF_NAME].strip()
            token = user_input[CONF_TOKEN].strip()
            if not host or "://" in host or "/" in host:
                errors[CONF_HOST] = "invalid_host"
            elif not name:
                errors[CONF_NAME] = "invalid_name"
            elif not token:
                errors[CONF_TOKEN] = "invalid_token"
            else:
                port = user_input[CONF_PORT]
                await self.async_set_unique_id(f"{host.casefold()}:{port}")
                self._abort_if_unique_id_configured()
                return self.async_create_entry(
                    title=name,
                    data={CONF_HOST: host, CONF_PORT: port, CONF_TOKEN: token},
                )

        schema = vol.Schema(
            {
                vol.Required(CONF_NAME, default="NestHub"): str,
                vol.Required(CONF_HOST): str,
                vol.Required(CONF_PORT, default=8124): vol.All(int, vol.Range(min=1, max=65535)),
                vol.Required(CONF_TOKEN): str,
            }
        )
        return self.async_show_form(step_id="user", data_schema=schema, errors=errors)
