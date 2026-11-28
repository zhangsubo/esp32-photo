idf_component_register(
    SRCS "src/softap_portal.cpp"
    INCLUDE_DIRS "include"
    REQUIRES frame_proto esp_wifi esp_netif esp_http_server esp_timer json
)
