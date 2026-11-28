idf_component_register(
    SRCS
        "app_main.cpp"
        "nvs_store.cpp"
        "sync_client.cpp"
    INCLUDE_DIRS "."
    REQUIRES frame_proto bsp_rev2 portal nvs_flash esp_wifi esp_netif esp_http_client mbedtls esp_timer json app_update
)
