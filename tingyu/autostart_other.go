//go:build !windows

package main

import "errors"

func autostartSupported() bool { return false }

func autostartState() (bool, string) { return false, "" }

func autostartEnable() error {
	return errors.New("当前系统不支持在应用内设置开机自启")
}

func autostartDisable() error {
	return errors.New("当前系统不支持在应用内设置开机自启")
}
