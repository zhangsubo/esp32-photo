idf_component_register(
    SRCS
        "src/epf1.cpp"
        "src/ota_manifest.cpp"
        "src/request_signer.cpp"
        "src/palette4.cpp"
        "src/config_merge.cpp"
        "src/crypto_backend_esp.cpp"
    INCLUDE_DIRS "include"
    REQUIRES mbedtls esp_hw_support
)
