package main

import (
	"encoding/json"
	"errors"
	"log"
	"net"
	"os"
	"syscall"
	"time"
)

// Devices announce themselves to this group.
var group = net.UDPAddr{IP: net.IPv4(224, 0, 0, 167), Port: port}

type found struct {
	home, ip  string
	port      int
	encrypted bool
}

func (receiver *Receiver) discover() {
	// A few at a time. If there are too many, they announce themselves again.
	others := make(chan found, 64)
	for range 4 {
		go func() {
			for other := range others {
				if receiver.post(other.ip, other.port, other.encrypted, "register", receiver.about(nil)) != nil {
					receiver.announce(other.home, false)
				}
			}
		}()
	}
	var home, said string
	var members net.PacketConn
	var last time.Time
	block := make([]byte, 65536)
	for {
		if time.Since(last) >= time.Second {
			last = time.Now()
			receiver.endStalled()
			if here := ownAddress(); here != home || here != "" && members == nil {
				if members != nil {
					members.Close()
					members = nil
				}
				if home = here; here != "" {
					var err error
					members, err = join(here)
					problem := ""
					if err != nil {
						if problem = err.Error(); problem != said {
							log.Printf("Other devices cannot find this one: %v", err)
						}
					}
					said = problem
				}
				receiver.lock.Lock()
				receiver.announcements = 3
				receiver.lock.Unlock()
			}
			if members != nil && receiver.shouldAnnounce() {
				receiver.announce(home, true)
			}
		}
		if members == nil {
			time.Sleep(time.Second)
			continue
		}
		_ = members.SetReadDeadline(last.Add(time.Second))
		length, from, err := members.ReadFrom(block)
		if err != nil {
			if !errors.Is(err, os.ErrDeadlineExceeded) {
				members.Close()
				members = nil
			}
			continue
		}
		var peer struct {
			Fingerprint string `json:"fingerprint"`
			Port        int    `json:"port"`
			Protocol    string `json:"protocol"`
			Announce    bool   `json:"announce"`
		}
		// Others may use this group for something else.
		if json.Unmarshal(block[:length], &peer) != nil || peer.Fingerprint == "" || peer.Fingerprint == receiver.identity.fingerprint || !peer.Announce {
			continue
		}
		select {
		case others <- found{home, from.(*net.UDPAddr).IP.String(), peer.Port, peer.Protocol == "https"}:
		default:
		}
	}
}

func (receiver *Receiver) shouldAnnounce() bool {
	receiver.lock.Lock()
	defer receiver.lock.Unlock()
	if receiver.announcements == 0 {
		return false
	}
	receiver.announcements--
	return true
}

// ownAddress is the one in the local network, or "" without one. This sends nothing.
func ownAddress() string {
	probe, err := net.DialUDP("udp4", nil, &group)
	if err != nil {
		return ""
	}
	defer probe.Close()
	return probe.LocalAddr().(*net.UDPAddr).IP.String()
}

func four(ip net.IP) (address [4]byte) {
	copy(address[:], ip.To4())
	return address
}

// join does by hand what net.ListenMulticastUDP does, because that takes the port for all addresses. LocalSend itself may run on
// the same computer, and beside it, only the group's own address is free.
func join(here string) (net.PacketConn, error) {
	socket, err := syscall.Socket(syscall.AF_INET, syscall.SOCK_DGRAM, 0)
	if err != nil {
		return nil, err
	}
	syscall.CloseOnExec(socket)
	err = errors.Join(
		syscall.SetsockoptInt(socket, syscall.SOL_SOCKET, syscall.SO_REUSEADDR, 1),
		syscall.Bind(socket, &syscall.SockaddrInet4{Port: group.Port, Addr: four(group.IP)}),
		syscall.SetsockoptIPMreq(socket, syscall.IPPROTO_IP, syscall.IP_ADD_MEMBERSHIP, &syscall.IPMreq{Multiaddr: four(group.IP), Interface: four(net.ParseIP(here))}),
		syscall.SetNonblock(socket, true),
	)
	file := os.NewFile(uintptr(socket), "group")
	// FilePacketConn makes a copy.
	defer file.Close()
	if err != nil {
		return nil, err
	}
	return net.FilePacketConn(file)
}

// announce tells the group who is here, and whether others should answer.
func (receiver *Receiver) announce(home string, answer bool) {
	message, err := json.Marshal(receiver.about(&answer))
	if err == nil {
		err = send(home, message)
	}
	if err != nil {
		log.Printf("Could not announce this device: %v", err)
	}
}

func send(home string, message []byte) error {
	dialer := net.Dialer{Control: func(_, _ string, connection syscall.RawConn) error {
		var problem error
		err := connection.Control(func(socket uintptr) {
			problem = syscall.SetsockoptInet4Addr(int(socket), syscall.IPPROTO_IP, syscall.IP_MULTICAST_IF, four(net.ParseIP(home)))
		})
		return errors.Join(err, problem)
	}}
	connection, err := dialer.Dial("udp4", group.String())
	if err != nil {
		return err
	}
	defer connection.Close()
	_, err = connection.Write(message)
	return err
}
