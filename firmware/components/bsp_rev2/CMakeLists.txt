idf_component_register(
    SRCS
        "src/epd_7in3e.cpp"
        "src/axp2101.cpp"
        "src/shtc3.cpp"
        "src/board_io.cpp"
    INCLUDE_DIRS "include"
    REQUIRES driver esp_driver_spi esp_driver_i2c esp_driver_gpio esp_timer freertos
)
