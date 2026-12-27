package main

import (
	"bytes"
	"context"
	"crypto/rand"
	"crypto/rsa"
	"crypto/sha256"
	"crypto/tls"
	"crypto/x509"
	"crypto/x509/pkix"
	"encoding/hex"
	"encoding/json"
	"encoding/pem"
	"errors"
	"fmt"
	"io"
	"io/fs"
	"log"
	"math/big"
	"net"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"time"

	. "github.com/mcMineyC/Rosebush/sdk/rosebush"
)

const (
	// How long a connection may be silent.
	patience   = 30 * time.Second
	maxRequest = 8 * 1024 * 1024
)

type identity struct {
	certificate tls.Certificate
	fingerprint string
}

// loadIdentity makes a certificate the first time. It is who this device is, so it stays the same.
func loadIdentity(data string) (identity, error) {
	certificate, key := filepath.Join(data, "certificate.pem"), filepath.Join(data, "key.pem")
	if _, err := os.Stat(certificate); errors.Is(err, fs.ErrNotExist) {
		if err := makeCertificate(certificate, key); err != nil {
			return identity{}, err
		}
	}
	pair, err := tls.LoadX509KeyPair(certificate, key)
	if err != nil {
		return identity{}, err
	}
	sum := sha256.Sum256(pair.Certificate[0])
	return identity{pair, strings.ToUpper(hex.EncodeToString(sum[:]))}, nil
}

func makeCertificate(certificate, key string) error {
	private, err := rsa.GenerateKey(rand.Reader, 2048)
	if err != nil {
		return err
	}
	number, err := rand.Int(rand.Reader, new(big.Int).Lsh(big.NewInt(1), 127))
	if err != nil {
		return err
	}
	now := time.Now()
	about := &x509.Certificate{
		SerialNumber: number, Subject: pkix.Name{CommonName: "LocalSend User"}, DNSNames: []string{"localsend"},
		// Clocks of phones are not always right.
		NotBefore: now.AddDate(0, 0, -1), NotAfter: now.AddDate(100, 0, 0), BasicConstraintsValid: true, IsCA: true,
	}
	signed, err := x509.CreateCertificate(rand.Reader, about, about, private.Public(), private)
	if err != nil {
		return err
	}
	secret, err := x509.MarshalPKCS8PrivateKey(private)
	if err != nil {
		return err
	}
	// The certificate comes last, because it says that both are there.
	if err := WriteFile(key, pem.EncodeToMemory(&pem.Block{Type: "PRIVATE KEY", Bytes: secret})); err != nil {
		return err
	}
	return WriteFile(certificate, pem.EncodeToMemory(&pem.Block{Type: "CERTIFICATE", Bytes: signed}))
}

// listen takes the usual port, unless it belongs to a LocalSend on the same computer. Announcements say which one it is.
func listen() (listener net.Listener, err error) {
	for number := port; number < port+10; number++ {
		if listener, err = net.Listen("tcp4", fmt.Sprintf(":%d", number)); err == nil {
			return listener, nil
		}
	}
	return nil, err
}

func (receiver *Receiver) serve(listener net.Listener) error {
	server := &http.Server{
		Handler: receiver, ReadHeaderTimeout: patience, IdleTimeout: patience,
		TLSConfig: &tls.Config{Certificates: []tls.Certificate{receiver.identity.certificate}},
		// LocalSend speaks HTTP/1.1.
		TLSNextProto: map[string]func(*http.Server, *tls.Conn, http.Handler){},
		// Connections that break are nothing special.
		ErrorLog: log.New(io.Discard, "", 0),
	}
	return server.ServeTLS(listener, "", "")
}

// patientReader gives up when nothing comes for a while, however long all of it takes.
type patientReader struct {
	body    io.Reader
	control *http.ResponseController
}

func (reader patientReader) Read(block []byte) (int, error) {
	if err := reader.control.SetReadDeadline(time.Now().Add(patience)); err != nil {
		return 0, err
	}
	length, err := reader.body.Read(block)
	if err == io.EOF {
		// From here on, silence only means that the sender waits for the answer.
		if err := reader.control.SetReadDeadline(time.Time{}); err != nil {
			return length, err
		}
	}
	return length, err
}

func (receiver *Receiver) ServeHTTP(answer http.ResponseWriter, request *http.Request) {
	ip, _, err := net.SplitHostPort(request.RemoteAddr)
	if err != nil {
		http.Error(answer, "Who are you?", http.StatusBadRequest)
		return
	}
	status, result, err := receiver.handle(request, ip, patientReader{request.Body, http.NewResponseController(answer)})
	if err != nil {
		var problem Problem
		if !errors.As(err, &problem) {
			problem = Problem{http.StatusInternalServerError, "It did not work"}
			var connection net.Error
			if !errors.Is(err, io.ErrUnexpectedEOF) && !errors.As(err, &connection) {
				log.Print(err)
			}
		}
		// Some of the body may still be on its way.
		answer.Header().Set("Connection", "close")
		status, result = problem.status, map[string]string{"message": problem.message}
	}
	if status == http.StatusNoContent {
		answer.WriteHeader(status)
		return
	}
	var contents []byte
	if result != nil {
		if contents, err = json.Marshal(result); err != nil {
			log.Print(err)
			status = http.StatusInternalServerError
		}
	}
	answer.Header().Set("Content-Type", "application/json")
	answer.WriteHeader(status)
	_, _ = answer.Write(contents)
}

func (receiver *Receiver) handle(request *http.Request, ip string, body io.Reader) (int, any, error) {
	query := request.URL.Query()
	switch request.Method + " " + request.URL.Path {
	case "GET " + api + "info":
		return 200, receiver.about(nil), nil
	case "POST " + api + "register":
		if _, err := readJSON(body); err != nil {
			return 0, nil, err
		}
		return 200, receiver.about(nil), nil
	case "POST " + api + "prepare-upload":
		contents, err := readJSON(body)
		if err != nil {
			return 0, nil, err
		}
		session, err := receiver.prepare(request.Context(), contents, ip)
		if err != nil {
			return 0, nil, err
		}
		if session == nil {
			return http.StatusNoContent, nil, nil
		}
		return 200, session, nil
	case "POST " + api + "upload":
		return 200, nil, receiver.upload(query, ip, body)
	case "POST " + api + "cancel":
		receiver.cancel(query, ip)
		return 200, nil, nil
	}
	return 0, nil, Problem{404, "Not found"}
}

func readJSON(body io.Reader) ([]byte, error) {
	contents, err := io.ReadAll(io.LimitReader(body, maxRequest+1))
	switch {
	case err != nil:
		return nil, err
	case len(contents) > maxRequest:
		return nil, Problem{400, "Too long"}
	case !json.Valid(contents):
		return nil, Problem{400, "Invalid body"}
	}
	return contents, nil
}

type about struct {
	Alias       string `json:"alias"`
	Version     string `json:"version"`
	Model       string `json:"deviceModel"`
	Type        string `json:"deviceType"`
	Fingerprint string `json:"fingerprint"`
	Port        int    `json:"port"`
	Protocol    string `json:"protocol"`
	Download    bool   `json:"download"`
	Announce    *bool  `json:"announce,omitempty"`
}

func (receiver *Receiver) about(announce *bool) about {
	receiver.lock.Lock()
	defer receiver.lock.Unlock()
	return about{receiver.name, version, "Rosebush", "desktop", receiver.identity.fingerprint, receiver.port, "https", false, announce}
}

func (receiver *Receiver) post(ip string, port int, encrypted bool, path string, body any) error {
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	var contents []byte
	if body != nil {
		var err error
		if contents, err = json.Marshal(body); err != nil {
			return err
		}
	}
	scheme := "http"
	if encrypted {
		scheme = "https"
	}
	request, err := http.NewRequestWithContext(ctx, http.MethodPost, fmt.Sprintf("%s://%s:%d%s%s", scheme, ip, port, api, path), bytes.NewReader(contents))
	if err != nil {
		return err
	}
	request.Header.Set("Content-Type", "application/json")
	client := http.Client{
		CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse },
		Transport: &http.Transport{DisableKeepAlives: true, TLSClientConfig: &tls.Config{
			// Everyone's certificate is their own. LocalSend wants to see ours, or it ignores us.
			InsecureSkipVerify: true,
			GetClientCertificate: func(*tls.CertificateRequestInfo) (*tls.Certificate, error) {
				return &receiver.identity.certificate, nil
			},
		}},
	}
	response, err := client.Do(request)
	if err != nil {
		return err
	}
	defer response.Body.Close()
	_, err = io.Copy(io.Discard, io.LimitReader(response.Body, maxRequest))
	return err
}
